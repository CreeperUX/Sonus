using Sonus.Core;
using Sonus.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;

namespace Sonus.Controls;

/// <summary>The right-hand panel: Now playing (cover, title, a lyrics card, audio facts, the artist, what comes next), the
/// Queue (hand-queued songs, then the rest of what is playing), or the devices (Sonus Connect, as Spotify's Connect
/// panel: DevicesView).</summary>
public sealed class NowPlayingPane : UserControl
{
    private readonly MusicService _music;
    private readonly IShell _shell;
    private readonly ConnectService _connect;
    private readonly SessionService? _session;
    private DevicesView? _devices;
    private readonly TextBlock _heading = Ui.Text("正在播放", size: 15, foreground: Ui.Brush("TextPrimaryBrush"), bold: true);
    // Sonus Connect version 2: where the session played last, when no device plays it
    private readonly TextBlock _whereLine = Ui.Text("", size: 12, foreground: Ui.Brush("AccentTextBrush"));
    private readonly StackPanel _titles;
    private readonly ContentControl _body = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch, VerticalContentAlignment = VerticalAlignment.Stretch, IsTabStop = false };
    // the devices' sheet: opaque, the panel's colour and bottom corners, over the body
    private readonly Border _sheet = new() { Background = Ui.Brush("PanelBrush"), CornerRadius = new CornerRadius(0, 0, SonusValues.Corner.Panel, SonusValues.Corner.Panel), Visibility = Visibility.Collapsed };
    private const float SheetRise = 48; // px the devices' sheet rises as it comes and sinks as it goes
    private bool _sheetLeaving;
    private int _sheetMoves;
    private string _mode = "now";
    private string? _shownTrack;
    private LyricsFollower? _lyrics;
    private StackPanel? _lyricLines;
    private ScrollViewer? _lyricScroll;
    private int _lyricLoad;

    public NowPlayingPane(MusicService music, IShell shell, ConnectService connect, SessionService? session)
    {
        _music = music; _shell = shell; _connect = connect; _session = session;
        // the same head as the library's: a 36 px line 12 px down (so both titles sit on one line), the button 16 px in
        var head = new Grid { Padding = new Thickness(16, 12, 16, 8), MinHeight = 56 };
        _titles = Ui.Column(0, _heading, _whereLine);
        _titles.VerticalAlignment = VerticalAlignment.Center;
        _whereLine.Visibility = Visibility.Collapsed;
        head.Children.Add(_titles);
        var close = Ui.IconButton(Glyphs.Close, "关闭右侧面板", (_, _) => CloseRequested?.Invoke(), 32, 12);
        close.HorizontalAlignment = HorizontalAlignment.Right; close.VerticalAlignment = VerticalAlignment.Center;
        close.Resources["ButtonForegroundPointerOver"] = Ui.Brush("TextPrimaryBrush");
        head.Children.Add(close);
        var root = new Grid();
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition());
        root.Children.Add(head);
        // the devices are a sheet over the rest (Spotify's Connect menu): it rises from the panel's bottom edge, toward the
        // bar's devices button, and sinks back into it; the body's area clips it
        var bodyArea = new Grid { Children = { _body, _sheet } };
        Grid.SetRow(bodyArea, 1); root.Children.Add(bodyArea);
        var area = ElementCompositionPreview.GetElementVisual(bodyArea);
        area.Clip = area.Compositor.CreateInsetClip();
        Content = root;
        _queueScroll = new ScrollViewer { Content = _queueRows, HorizontalScrollMode = ScrollMode.Disabled };
        // a song dragged to the panel's edge scrolls it
        _queueScroll.AllowDrop = true;
        _queueScroll.AddHandler(DragOverEvent, new DragEventHandler((_, e) =>
        {
            double y = e.GetPosition(_queueScroll).Y, edge = 48;
            double by = y < edge ? y - edge : y > _queueScroll.ViewportHeight - edge ? y - (_queueScroll.ViewportHeight - edge) : 0;
            if (by != 0) _queueScroll.ChangeView(null, _queueScroll.VerticalOffset + by / 2, null, disableAnimation: true);
        }), true);
        // a song may be let go anywhere in the list, in the gap between two rows too
        _queueRows.Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent); // (else the gaps are not there for the pointer)
        _queueRows.AllowDrop = true;
        _queueRows.DragOver += (_, e) => Mark(QueueRow.Accept(e) ? Beside(e) : null);
        _queueRows.DragLeave += (_, _) => Mark(null);
        _queueRows.Drop += (_, e) =>
        {
            var to = QueueRow.Accept(e) ? Beside(e) : null;
            Mark(null);
            if (to is var (over, after) && _dragged?.Entry is { } moved) Move(QueueMoves.To(_music.Queue.Entries, moved.Id, over.Entry!.Id, after));
            _dragged = null;
        };
        AutomationProperties.SetName(_queueRows, "播放队列");
        music.PlayerChanged += () => { if (_mode == "now" && music.Queue.Current != _shownTrack) RenderNow(); else if (_mode == "queue") RenderQueue(); UpdateHeading(); };
        music.QueueChanged += () => { if (_mode == "queue") RenderQueue(); else RenderNext(); };
        music.LibraryChanged += () => { if (_mode == "queue") RenderQueue(); else if (_mode == "now") RenderNow(force: true); }; // the songs are other objects now
        music.TrackChanged += t => { if (_mode == "now" && t.Id == _shownTrack) RenderNow(force: true); };
        music.PositionChanged += FollowLyrics;
        RenderNow();
    }

    public event Action? CloseRequested;
    /// <summary>It shows something else now (now, queue, devices).</summary>
    public event Action? ModeChanged;
    public string Mode => _mode;

    /// <summary>Shows now playing, the queue or the devices. <paramref name="animate"/> false: the panel is coming in
    /// itself, and that is the motion.</summary>
    public void Show(string mode, bool animate = true)
    {
        string was = _mode;
        _mode = mode;
        animate &= was != mode;
        if (mode == "devices")
        {
            _devices ??= new DevicesView(_music, _connect, _session);
            _devices.Refresh(force: true);
            OpenSheet(animate);
        }
        else
        {
            if (mode == "queue") RenderQueue(animate); else RenderNow(force: true);
            if (was == "devices") CloseSheet(animate); // it sinks away from what is under it
            else if (animate) Motion.Enter(_body, rise: 14, move: TimeSpan.FromMilliseconds(240)); // now playing and the queue: one rises in where the other was
        }
        UpdateHeading();
        if (animate) Motion.Swap(_titles);
        ModeChanged?.Invoke();
    }

    /// <summary>The devices' sheet rises over the body and fades in (--cx-motion-sheet); once it is up, the body under it
    /// leaves the layout (nothing hidden is reachable).</summary>
    private void OpenSheet(bool animate)
    {
        int move = ++_sheetMoves;
        bool leaving = _sheetLeaving;
        _sheetLeaving = false;
        _sheet.Child ??= _devices; // in the window only while shown: it follows the devices then
        _sheet.Visibility = Visibility.Visible;
        _sheet.IsHitTestVisible = true;
        void Covered() { if (move == _sheetMoves) _body.Visibility = Visibility.Collapsed; }
        if (leaving) Motion.SlideBack(_sheet); // it was sinking: back up from there
        else if (animate) Motion.Enter(_sheet, rise: SheetRise, move: Motion.Sheet);
        else { Covered(); return; }
        if (Motion.Enabled) Motion.After(Motion.Sheet, Covered); else Covered();
    }

    /// <summary>The devices' sheet sinks and fades out (the exit curve), showing what is under it, then leaves.</summary>
    private void CloseSheet(bool animate)
    {
        int move = ++_sheetMoves;
        _body.Visibility = Visibility.Visible;
        void Gone() { if (move != _sheetMoves) return; _sheetLeaving = false; _sheet.Visibility = Visibility.Collapsed; _sheet.Child = null; }
        if (!animate || !Motion.Enabled) { Gone(); return; }
        _sheetLeaving = true;
        _sheet.IsHitTestVisible = false;
        Motion.SlideOut(_sheet, Gone, drop: SheetRise);
    }

    private void UpdateHeading()
    {
        _heading.Text = _mode switch { "queue" => "播放队列", "devices" => "连接到设备", _ => _music.Queue.Context?.Label is { Length: > 0 } l ? l : "正在播放" };
        // where it played last (where it plays now is the strip under the bar; the devices say it themselves)
        string? last = _mode != "devices" && _session?.ActiveElsewhere is null ? _music.Where : null;
        _whereLine.Text = last ?? "";
        _whereLine.Visibility = last is null ? Visibility.Collapsed : Visibility.Visible;
    }

    // ---------------------------------------------------------------- Now playing
    private StackPanel? _nextBox;

    private void RenderNow(bool force = false)
    {
        var t = _music.Current;
        if (!force && t?.Id == _shownTrack && _body.Content is not null) return;
        bool another = t?.Id != _shownTrack; // a new song comes in; the same one redrawn (liked, say) does not move
        _shownTrack = t?.Id;
        _lyrics = null; _lyricLines = null; CurrentLyric = null;
        if (t is null)
        {
            var icon = Ui.Icon(Glyphs.Music, 32, Ui.Brush("TextTertiaryBrush"));
            var heading = Ui.Text("还没有播放任何歌曲", size: 15, foreground: Ui.Brush("TextPrimaryBrush"), bold: true);
            heading.HorizontalAlignment = HorizontalAlignment.Center;
            var hint = Ui.Text("双击任意歌曲开始播放。", "MutedTextStyle");
            hint.HorizontalAlignment = HorizontalAlignment.Center;
            var empty = Ui.Column(8, icon, heading, hint);
            empty.HorizontalAlignment = HorizontalAlignment.Center;
            empty.VerticalAlignment = VerticalAlignment.Center;
            empty.Margin = new Thickness(24, 0, 24, 48);
            _body.Content = empty;
            return;
        }
        var body = new StackPanel { Spacing = 16, Padding = new Thickness(16, 0, 16, 24) };
        var artBox = new Viewbox { Child = new Grid { Width = 300, Height = 300, Children = { new Artwork(300, false, Glyphs.Album, SonusValues.Corner.Panel) { Url = _music.CoverUrl(t.AlbumId, 600) } } }, Stretch = Stretch.Uniform };
        body.Children.Add(artBox);
        if (another) Motion.ScaleIn(artBox, 0.9f);

        var title = Ui.Link(t.Title, () => _shell.Navigate($"album:{t.AlbumId}"), 22, Ui.Brush("TextPrimaryBrush"), bold: true);
        var artist = Ui.Link(t.Artist, () => _shell.Navigate($"artist:{t.ArtistId}"), 14, reach: Ui.Reach.Down);
        Button? like = null;
        like = Ui.IconButton(t.Liked ? Glyphs.HeartFill : Glyphs.Heart, t.Liked ? "取消喜欢" : "喜欢", async (_, _) => { Motion.Pop(like!); await _shell.Run(() => _music.SetLikedAsync(t.Id, !t.Liked)); });
        like.Foreground = t.Liked ? Ui.Brush("AccentTextBrush") : Ui.Brush("TextSecondaryBrush");
        var titleRow = new Grid();
        titleRow.ColumnDefinitions.Add(new ColumnDefinition());
        titleRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        titleRow.Children.Add(Ui.Column(0, title, artist));
        Grid.SetColumn(like, 1); titleRow.Children.Add(like);
        body.Children.Add(titleRow);

        // lyrics card: a few lines around the current one
        _lyricLines = new StackPanel { Spacing = 6 };
        _lyricScroll = new ScrollViewer { Content = _lyricLines, Height = 170, VerticalScrollBarVisibility = ScrollBarVisibility.Hidden };
        Ui.OnScrolledByHand(_lyricScroll, () => _lyrics?.Scrolled());
        var full = Ui.IconButton(Glyphs.Expand, "全屏查看歌词", (_, _) => _shell.Navigate("lyrics"), 30, 12);
        body.Children.Add(Card("歌词", _lyricScroll, full));
        _ = LoadLyrics(t);

        var facts = new StackPanel { Spacing = 6 };
        void Fact(string k, string v, bool mono = false, bool quiet = false)
        {
            var g = new Grid(); g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(80) }); g.ColumnDefinitions.Add(new ColumnDefinition());
            g.Children.Add(Ui.Text(k, "MutedTextStyle"));
            var val = Ui.Text(v, mono ? "FigureTextStyle" : null, size: mono ? 12.5 : 13, foreground: Ui.Brush(quiet ? "TextSecondaryBrush" : "TextPrimaryBrush"));
            val.TextWrapping = TextWrapping.Wrap; Grid.SetColumn(val, 1); g.Children.Add(val); facts.Children.Add(g);
        }
        Fact("编码", t.Codec + (t.IsLossless ? "（无损）" : t.Codec.StartsWith("DSD", StringComparison.Ordinal) ? "" : "（有损）"));
        if (t.SampleRate > 0) Fact("采样率", t.SampleRate >= 1_000_000 ? $"{t.SampleRate / 1_000_000.0:0.###} MHz" : $"{t.SampleRate / 1000.0:0.#} kHz", mono: true);
        if (t.BitDepth > 1) Fact("位深", $"{t.BitDepth} bit", mono: true);
        if (t.Bitrate > 0) Fact("比特率", $"{t.Bitrate} kbps", mono: true);
        Fact("回放增益", t.TrackGain is null && t.AlbumGain is null ? "无" : $"歌曲 {t.TrackGain:+0.00;-0.00} dB · 专辑 {t.AlbumGain:+0.00;-0.00} dB", mono: t.TrackGain is not null || t.AlbumGain is not null);
        if (t.Size > 0) Fact("文件大小", Formats.Size(t.Size), mono: true);
        Fact("播放次数", $"{t.PlayCount} 次 · 上次 {Formats.Relative(t.LastPlayed)}");
        if (t.Path.Length > 0) Fact("位置", t.Path, mono: true, quiet: true);
        body.Children.Add(Card("音频信息", facts, null));

        if (_music.Library.Artist(t.ArtistId) is { } a)
        {
            var artistBody = Ui.Row(12, new Artwork(56, true, Glyphs.Artist) { Url = _music.CoverUrl(a.AlbumIds.FirstOrDefault(), 128) },
                Ui.Column(2, Ui.Link(a.Name, () => _shell.Navigate($"artist:{a.Id}"), 15, Ui.Brush("TextPrimaryBrush"), bold: true), Ui.Text($"{a.Genre} · {a.AlbumIds.Count} 张专辑", "MutedTextStyle")));
            body.Children.Add(Card("关于艺人", artistBody, null));
        }

        _nextBox = new StackPanel();
        var openQueue = Ui.Link("打开播放队列", () => Show("queue"), 13);
        body.Children.Add(Card("接下来播放", _nextBox, openQueue));
        RenderNext();
        _body.Content = new ScrollViewer { Content = body, HorizontalScrollMode = ScrollMode.Disabled };
        if (another) Motion.Enter(body, rise: 8);
    }

    private void RenderNext()
    {
        if (_nextBox is null) return;
        _nextBox.Children.Clear();
        var next = _music.Library.Track(_music.Queue.Peek());
        if (next is null) { _nextBox.Children.Add(Ui.Text("队列里没有歌曲", "MutedTextStyle")); return; }
        _nextBox.Children.Add(Ui.Row(12, new Artwork(44, false) { Url = _music.CoverUrl(next.AlbumId, 96) }, Ui.Column(2, Ui.Text(next.Title, "CardTitleStyle"), Ui.Text(next.Artist, "MutedTextStyle"))));
    }

    private static Border Card(string title, UIElement content, UIElement? action)
    {
        var head = new Grid { Margin = new Thickness(0, 0, 0, 10) };
        head.Children.Add(Ui.Text(title, size: 15, foreground: Ui.Brush("TextPrimaryBrush"), bold: true));
        if (action is FrameworkElement a) { a.HorizontalAlignment = HorizontalAlignment.Right; a.VerticalAlignment = VerticalAlignment.Center; head.Children.Add(a); }
        var card = new Border { Background = Ui.Brush("RaisedBrush"), CornerRadius = new CornerRadius(SonusValues.Corner.Panel), Padding = new Thickness(16), Child = Ui.Column(0, head, content) };
        AutomationProperties.SetName(card, title);
        return card;
    }

    private async Task LoadLyrics(Track t)
    {
        int load = ++_lyricLoad;
        IReadOnlyList<LyricLine>? lines = null;
        bool failed = false;
        try { lines = await _music.LyricsAsync(t); } catch (Exception ex) { Log.Write($"lyrics: {ex.Message}"); failed = true; }
        if (load != _lyricLoad || _shownTrack != t.Id || _lyricLines is null) return; // a newer load (or another song) owns the card
        _lyrics = null;
        _lyricLines.Children.Clear();
        if (failed) // not "no lyrics" (rule L4)
        {
            _lyricLines.Children.Add(Ui.Text("歌词未能载入", "MutedTextStyle"));
            _lyricLines.Children.Add(Ui.Link("重试", () => _ = LoadLyrics(t), 13, Ui.Brush("AccentTextBrush")));
            return;
        }
        if (lines is not { Count: > 0 }) { _lyricLines.Children.Add(Ui.Text("这首歌没有歌词", "MutedTextStyle")); return; }
        _lyrics = new LyricsFollower(lines);
        foreach (var l in lines)
        {
            var tb = Ui.Text(l.Text.Length > 0 ? l.Text : _lyrics.IsTimed ? "♪" : " ", size: 15, foreground: Ui.Brush("TextPrimaryBrush"), bold: true);
            tb.TextWrapping = TextWrapping.Wrap;
            tb.Opacity = _lyrics.IsTimed ? Dim : 1; // without times no line is lit: all are there to be read
            Motion.OpacityFade(tb);
            _lyricLines.Children.Add(tb);
        }
        FollowLyrics(_music.Position);
    }

    private void FollowLyrics(double position)
    {
        if (_lyrics is not { IsTimed: true } lyrics || _lyricLines is null || _lyricScroll is null) return;
        var (lit, bring) = lyrics.At(position);
        int at = lyrics.Line;
        if (lit)
        {
            for (int i = 0; i < _lyricLines.Children.Count; i++)
                if (_lyricLines.Children[i] is TextBlock tb) tb.Opacity = i == at ? 1 : Dim;
            CurrentLyric = at >= 0 && _lyricLines.Children[at] is TextBlock line ? line.Text : null;
        }
        if (bring && _lyricLines.Children[at] is FrameworkElement el)
        {
            _lyricScroll.UpdateLayout(); // lines just added are not measured yet: scrolling to them would do nothing
            var p = el.TransformToVisual(_lyricLines).TransformPoint(new Windows.Foundation.Point(0, 0));
            _lyricScroll.ChangeView(null, Math.Max(0, p.Y - _lyricScroll.ViewportHeight / 3), null, disableAnimation: !Motion.Enabled);
        }
    }

    private const double Dim = 0.62; // lines that are not being sung: 4.5 : 1 or more on the card in both themes

    /// <summary>The lyrics card's lit line (tests read it), or null.</summary>
    public string? CurrentLyric { get; private set; }

    // ---------------------------------------------------------------- Queue
    private readonly StackPanel _queueRows = new() { Spacing = 8, Padding = new Thickness(8, 0, 8, 24) };
    private readonly ScrollViewer _queueScroll;
    private List<object?> _shownQueue = [];
    private QueueRow? _dragged;
    private bool _moving;
    private int? _focusAt; // the moved song's place among the entries: its row gets the focus back

    /// <summary>The queue as it is now. Rows are only made anew when it changed, and the panel stays where it was scrolled to.</summary>
    private void RenderQueue(bool animate = false)
    {
        var current = _music.Current;
        var entries = _music.Queue.Entries;
        var manual = entries.Where(e => e.Manual).ToList();
        var rest = entries.Where(e => !e.Manual).Take(100).ToList();
        // (with the songs themselves: one becomes known, and all are others once the library was read again)
        List<object?> shown = [current, _music.Queue.Context?.Label, .. manual.Concat(rest).SelectMany(e => new object?[] { e.Id, _music.Library.Track(e.TrackId) })];
        bool same = !animate && shown.SequenceEqual(_shownQueue) && _body.Content as ScrollViewer == _queueScroll;
        _shownQueue = shown;
        if (same) return;
        // the row that has the focus: the one in its place gets it
        var rows = _queueRows.Children.OfType<QueueRow>().Where(r => r.Entry is not null).ToList();
        var focused = rows.Find(r => r.FocusState != FocusState.Unfocused);
        int? focus = _focusAt ?? (focused is null ? null : rows.IndexOf(focused));
        var how = focused?.FocusState is FocusState.Keyboard or null ? FocusState.Keyboard : FocusState.Programmatic;
        _focusAt = null;

        _queueRows.Children.Clear();
        int rowIndex = 0;
        void AddRow(QueueRow row)
        {
            if (animate && rowIndex < SonusValues.Motion.RowCount) Motion.Stagger(row, rowIndex);
            rowIndex++;
            row.Dragged += r => _dragged = r;
            row.Stepped += (r, direction) => Move(QueueMoves.Step(_music.Queue.Entries, r.Entry!.Id, direction), keepFocus: true);
            _queueRows.Children.Add(row);
        }
        void AddSection(string title, Action? clear, bool? manualSection)
        {
            var head = Section(title, clear);
            if (manualSection is { } section)
            {
                // dropped on a heading: to the start of its songs
                head.AllowDrop = true;
                head.DragOver += (_, e) => { if (QueueRow.Accept(e)) Mark(null); };
                head.Drop += (_, e) => { if (QueueRow.Accept(e) && _dragged?.Entry is { } moved) Move(QueueMoves.ToStart(_music.Queue.Entries, moved.Id, section)); _dragged = null; };
            }
            _queueRows.Children.Add(head);
        }
        if (current is not null)
        {
            AddSection("正在播放", null, null);
            AddRow(new QueueRow(_music, _shell, current, null));
        }
        if (manual.Count > 0)
        {
            AddSection("接下来播放", () => Clear(manual: true), true);
            foreach (var e in manual) if (_music.Library.Track(e.TrackId) is { } t) AddRow(new QueueRow(_music, _shell, t, e));
        }
        if (rest.Count > 0)
        {
            AddSection($"接下来：{_music.Queue.Context?.Label}", () => Clear(manual: false), false);
            foreach (var e in rest) if (_music.Library.Track(e.TrackId) is { } t) AddRow(new QueueRow(_music, _shell, t, e));
        }
        if (current is null && entries.Count == 0) _queueRows.Children.Add(Ui.Text("队列里没有歌曲", "MutedTextStyle"));
        if (_body.Content as ScrollViewer != _queueScroll) _body.Content = _queueScroll;
        if (animate) _queueScroll.ChangeView(null, 0, null, disableAnimation: true);
        if (focus is { } at && _queueRows.Children.OfType<QueueRow>().Where(r => r.Entry is not null).ToList() is { Count: > 0 } now)
        {
            var row = now[Math.Clamp(at, 0, now.Count - 1)];
            UiThread.Post(DispatcherQueue, "the focus in the queue", () => { if (row.IsLoaded) row.Focus(how); }, Microsoft.UI.Dispatching.DispatcherQueuePriority.Low); // once it is laid out
        }
    }

    /// <summary>Clearing asks nothing; what was queued by hand can be taken back (rule W6).</summary>
    private void Clear(bool manual) => _ = _shell.Run(async () =>
    {
        if (await _music.QueueClearAsync(manual) is { Count: > 0 } songs)
            _shell.ShowToast(new($"已清除 {songs.Count} 首", ActionLabel: "撤销", Action: () => _ = _shell.Run(() => _music.QueueAddAsync(songs, next: true))));
    });

    /// <summary>The row beside which a song let go here goes, and whether after it.</summary>
    private (QueueRow Row, bool After)? Beside(DragEventArgs e)
    {
        var rows = _queueRows.Children.OfType<QueueRow>().Where(r => r.Entry is not null).ToList();
        return QueueMoves.Beside(rows.Select(r => ((double)r.ActualOffset.Y, r.ActualOffset.Y + r.ActualHeight)).ToList(), e.GetPosition(_queueRows).Y) is var (row, after) ? (rows[row], after) : null;
    }

    private QueueRow? _marked;

    /// <summary>Shows where the dragged song will go (null: nowhere here).</summary>
    private void Mark((QueueRow Row, bool After)? to)
    {
        if (_marked != to?.Row) _marked?.ShowLine(null);
        _marked = to?.Row;
        _marked?.ShowLine(to?.After);
    }

    /// <summary>One move at a time: the next one is worked out from the queue as the server has it then.</summary>
    private async void Move(QueueMove? move, bool keepFocus = false)
    {
        if (move is null || _moving) return;
        _moving = true;
        _focusAt = keepFocus ? move.Order.ToList().IndexOf(move.Keys[0]) : null;
        try { await _shell.Run(() => _music.QueueMoveAsync(move)); }
        finally { _moving = false; _focusAt = null; }
    }

    private static Grid Section(string title, Action? clear)
    {
        var g = new Grid { Padding = new Thickness(8, 12, 8, 4) };
        g.Children.Add(Ui.Text(title, size: 14, foreground: Ui.Brush("TextPrimaryBrush"), bold: true));
        if (clear is not null)
        {
            var b = Ui.Link("清除", clear, 13);
            AutomationProperties.SetName(b, $"清除{title}");
            b.HorizontalAlignment = HorizontalAlignment.Right;
            g.Children.Add(b);
        }
        return g;
    }
}
