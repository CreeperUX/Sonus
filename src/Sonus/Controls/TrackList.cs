using System.Collections.ObjectModel;
using System.ComponentModel;
using Sonus.Core;
using Sonus.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Markup;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;

namespace Sonus.Controls;

/// <summary>One row of a track list: the song and how it shows (playing, liked).</summary>
public sealed class TrackRow(Track track, int index) : INotifyPropertyChanged
{
    public Track Track { get; } = track;
    /// <summary>Its place in the list it was made from: which copy it is of a song that is there twice.</summary>
    public int Place { get; set; }
    private int _index = index;
    public int Index { get => _index; set { if (_index == value) return; _index = value; Raise(nameof(IndexText)); } }
    public string Title => Track.Title;
    public string Artist => Track.Artist;
    public string Album => Track.Album;
    public string Duration => Formats.Duration(Track.Duration);
    public string? Cover { get; init; }
    public bool IsCurrent { get; private set; }
    public bool IsPlaying { get; private set; }

    public string IndexText => Index.ToString(System.Globalization.CultureInfo.InvariantCulture);
    /// <summary>The playing row shows level bars in place of its number (moving while it plays), as foobar2k's.</summary>
    public UIElement? Indicator => IsCurrent ? new EqBars(IsPlaying, colour: "AccentTextOnWindowBrush") : null;
    public Visibility NumberVisibility => IsCurrent ? Visibility.Collapsed : Visibility.Visible;
    public UIElement HeartIcon => new KitIcon(Track.Liked ? Glyphs.HeartFill : Glyphs.Heart, 15);
    public UIElement MoreIcon => new KitIcon(Glyphs.More, 16);
    public Brush TitleBrush => IsCurrent ? Ui.Brush("AccentTextOnWindowBrush") : Ui.Brush("TextPrimaryBrush");
    public Brush IndexBrush => IsCurrent ? Ui.Brush("AccentTextOnWindowBrush") : Ui.Brush("MutedOnWindowBrush");
    public string HeartGlyph => Track.Liked ? Glyphs.HeartFill : Glyphs.Heart;
    public Brush HeartBrush => Track.Liked ? Ui.Brush("AccentTextOnWindowBrush") : Ui.Brush("QuietOnWindowBrush");
    public string HeartName => (Track.Liked ? "取消喜欢 " : "喜欢 ") + Track.Title;
    public string MoreName => $"{Track.Title} 的更多选项";

    public void SetState(bool current, bool playing)
    {
        if (IsCurrent == current && IsPlaying == playing) return;
        IsCurrent = current; IsPlaying = playing;
        Raise(nameof(Indicator), nameof(NumberVisibility), nameof(TitleBrush), nameof(IndexBrush));
    }

    public void RefreshLike() => Raise(nameof(HeartGlyph), nameof(HeartIcon), nameof(HeartBrush), nameof(HeartName));

    private void Raise(params string[] names) { foreach (var n in names) PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(n)); }
    public event PropertyChangedEventHandler? PropertyChanged;

    /// <summary>The row's accessible name.</summary>
    public override string ToString() => $"{Track.Title} · {Track.Artist}";
}

/// <summary>
/// A list of songs (album, playlist, artist's popular songs, search results, the queue's context): number or cover, title and
/// artist, album, like, duration and "more". Double-click or Enter plays from that song within the list's context; the
/// right button or "…" opens the song menu. Own playlists can be reordered by dragging. As a page, it opens at the song
/// that plays when its album or playlist is the one playing.
/// </summary>
public sealed class TrackList : UserControl
{
    private readonly ListView _list;
    private ObservableCollection<TrackRow> _rows = [];
    private readonly Grid? _columns;
    private DateTime _shownAt = DateTime.MaxValue.AddDays(-1);
    private readonly MusicService _music;
    private readonly IShell _shell;
    private readonly Func<IReadOnlyList<string>>? _contextIds;
    private readonly bool _showAlbum, _covers;
    private bool _page, _jumped;
    private IReadOnlyList<string> _ids = []; // the songs it was made from: rows know their places in it

    public string ContextKind { get; }
    public string ContextId { get; }
    /// <summary>The playlist the rows belong to (its menu offers "remove from playlist").</summary>
    public string? PlaylistId { get; init; }
    /// <summary>A song was dragged: the songs as they were shown, its place among them, and the place of the song it is before
    /// now (null: at the end).</summary>
    public event Action<IReadOnlyList<string>, int, int?>? Reordered;

    private const string RowTemplate = """
        <DataTemplate xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml">
          <Grid Height="{StaticResource SonusSizeSongRow}" ColumnSpacing="12" Background="Transparent">
            <Grid.ColumnDefinitions>
              <ColumnDefinition Width="32"/><ColumnDefinition Width="{{CoverWidth}}"/><ColumnDefinition Width="3*"/><ColumnDefinition Width="{{AlbumWidth}}"/>
              <ColumnDefinition Width="32"/><ColumnDefinition Width="48"/><ColumnDefinition Width="32"/>
            </Grid.ColumnDefinitions>
            <Grid>
              <TextBlock Text="{Binding IndexText}" Visibility="{Binding NumberVisibility}" FontFamily="{StaticResource AppFigureFont}" Foreground="{Binding IndexBrush}" FontSize="{StaticResource SonusFontSizeFigures}" HorizontalAlignment="Right" VerticalAlignment="Center"/>
              <ContentPresenter Content="{Binding Indicator}" HorizontalAlignment="Right" VerticalAlignment="Center" Margin="0,0,1,0"/>
            </Grid>
            <Border Grid.Column="1" Width="{StaticResource SonusSizeSongCover}" Height="{StaticResource SonusSizeSongCover}" CornerRadius="{StaticResource SonusCornerSmallCover}" Background="{ThemeResource SonusRaisedBrush}" Visibility="{{CoverVisibility}}">
              <Image x:Name="Cover" Stretch="UniformToFill"/>
            </Border>
            <StackPanel Grid.Column="2" VerticalAlignment="Center" Spacing="1">
              <TextBlock Text="{Binding Title}" Foreground="{Binding TitleBrush}" FontSize="{StaticResource SonusFontSizeSongTitle}" TextTrimming="CharacterEllipsis"/>
              <TextBlock Text="{Binding Artist}" Style="{StaticResource MutedOnPageStyle}"/>
            </StackPanel>
            <TextBlock Grid.Column="3" Text="{Binding Album}" Style="{StaticResource MutedOnPageStyle}" VerticalAlignment="Center"/>
            <Button x:Name="LikeButton" Grid.Column="4" Style="{StaticResource IconButtonStyle}" Width="32" Height="32" FontSize="14" Content="{Binding HeartIcon}" Foreground="{Binding HeartBrush}" AutomationProperties.Name="{Binding HeartName}"/>
            <TextBlock Grid.Column="5" Text="{Binding Duration}" Style="{StaticResource FigureTextStyle}" Foreground="{ThemeResource SonusMutedOnWindowBrush}" HorizontalAlignment="Right" VerticalAlignment="Center"/>
            <Button x:Name="MoreButton" Grid.Column="6" Style="{StaticResource IconButtonStyle}" Width="32" Height="32" Content="{Binding MoreIcon}" AutomationProperties.Name="{Binding MoreName}"/>
          </Grid>
        </DataTemplate>
        """;

    public TrackList(MusicService music, IShell shell, string contextKind, string contextId, IReadOnlyList<string> ids, bool showAlbum = true, bool covers = false,
        bool reorderable = false, Func<IReadOnlyList<string>>? contextIds = null, string label = "歌曲", bool header = true)
    {
        _music = music; _shell = shell; ContextKind = contextKind; ContextId = contextId; _showAlbum = showAlbum; _covers = covers; _contextIds = contextIds;
        string xaml = RowTemplate.Replace("{{CoverWidth}}", covers ? $"{SonusValues.Size.SongCover:0}" : "0").Replace("{{CoverVisibility}}", covers ? "Visible" : "Collapsed").Replace("{{AlbumWidth}}", showAlbum ? "2*" : "0");
        _list = new ListView
        {
            ItemsSource = _rows, ItemTemplate = (DataTemplate)XamlReader.Load(xaml), SelectionMode = ListViewSelectionMode.Single,
            IsItemClickEnabled = false, CanReorderItems = reorderable, AllowDrop = reorderable, CanDragItems = reorderable, Padding = new Thickness(0),
        };
        // rows come in with the page (Motion.Enter), not each from the side; adding, removing and dragging still animate
        _list.ItemContainerTransitions = new Microsoft.UI.Xaml.Media.Animation.TransitionCollection { new Microsoft.UI.Xaml.Media.Animation.AddDeleteThemeTransition(), new Microsoft.UI.Xaml.Media.Animation.ReorderThemeTransition() };
        ScrollViewer.SetVerticalScrollMode(_list, ScrollMode.Disabled);
        ScrollViewer.SetVerticalScrollBarVisibility(_list, ScrollBarVisibility.Disabled);
        AutomationProperties.SetName(_list, label);
        _list.ContainerContentChanging += Wire;
        _list.DoubleTapped += (_, e) => { if ((e.OriginalSource as FrameworkElement)?.DataContext is TrackRow r) PlayFrom(r); };
        _list.KeyDown += (_, e) => { if (e.Key == Windows.System.VirtualKey.Enter && _list.SelectedItem is TrackRow r) { PlayFrom(r); e.Handled = true; } };
        _list.RightTapped += (_, e) =>
        {
            if ((e.OriginalSource as FrameworkElement)?.DataContext is TrackRow r && e.OriginalSource is FrameworkElement fe) { ShowMenu(r, fe, e.GetPosition(fe)); e.Handled = true; }
        };
        if (reorderable) _list.DragItemsCompleted += OnDragged;

        var root = new StackPanel();
        if (header) root.Children.Add(_columns = Header());
        root.Children.Add(_list);
        Content = root;
        SetIds(ids);
        music.PlayerChanged += SyncState;
        music.TrackChanged += OnTrackChanged;
        Unloaded += (_, _) => { music.PlayerChanged -= SyncState; music.TrackChanged -= OnTrackChanged; };
        _list.Loaded += (_, _) => { _shownAt = DateTime.UtcNow; JumpToPlaying(); };
        Loaded += (_, _) => { music.PlayerChanged -= SyncState; music.TrackChanged -= OnTrackChanged; music.PlayerChanged += SyncState; music.TrackChanged += OnTrackChanged; SyncState(); };
    }

    private Grid Header()
    {
        // lined up with the rows: a ListViewItem's content starts 16 px in and ends 12 px before its edge
        var g = new Grid { ColumnSpacing = 12, Padding = new Thickness(16, 0, 12, 8), BorderBrush = Ui.Brush("LineBrush"), BorderThickness = new Thickness(0, 0, 0, 1), Margin = new Thickness(0, 0, 0, 8) };
        foreach (var w in new[] { new GridLength(32), new GridLength(_covers ? SonusValues.Size.SongCover : 0), new GridLength(3, GridUnitType.Star), _showAlbum ? new GridLength(2, GridUnitType.Star) : new GridLength(0), new GridLength(32), new GridLength(48), new GridLength(32) })
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = w });
        void Add(FrameworkElement e, int col) { Grid.SetColumn(e, col); g.Children.Add(e); }
        var hash = Ui.Text("#", "MutedOnPageStyle"); hash.HorizontalAlignment = HorizontalAlignment.Right; Add(hash, 0);
        Add(Ui.Text("标题", "MutedOnPageStyle"), 2);
        if (_showAlbum) Add(Ui.Text("专辑", "MutedOnPageStyle"), 3);
        var clock = Ui.Icon(Glyphs.Clock, 13, Ui.Brush("MutedOnWindowBrush")); clock.HorizontalAlignment = HorizontalAlignment.Right; Ui.Name(clock, "时长"); Add(clock, 5);
        return g;
    }

    /// <summary>
    /// Makes the list the page's scroller: <paramref name="head"/> (then the column header) scrolls above the rows and
    /// <paramref name="foot"/> below them. Only the rows in view, and a screen or so around them, are created.
    /// </summary>
    public void AsPage(StackPanel head, UIElement? foot, double padding)
    {
        if (Content is StackPanel root) root.Children.Clear();
        var top = new StackPanel { Spacing = head.Spacing };
        top.Children.Add(head); // the page may still add to it (search results arrive later): the columns stay last
        if (_columns is not null) top.Children.Add(_columns);
        _list.Header = top;
        _list.Footer = foot;
        _list.Padding = new Thickness(padding, 0, padding, 32);
        ScrollViewer.SetVerticalScrollMode(_list, ScrollMode.Enabled);
        ScrollViewer.SetVerticalScrollBarVisibility(_list, ScrollBarVisibility.Auto);
        Content = _list;
        _page = true;
    }

    /// <summary>
    /// The page of what plays (its album, playlist…) opens at the song that plays, in the middle of the view, once: the
    /// rows are virtualised, so the list is first brought to it and then centred on its row once that row exists.
    /// </summary>
    private void JumpToPlaying()
    {
        if (_jumped || !_page || !_list.IsLoaded || !_music.IsContext(ContextKind, ContextId) || PlayingRow() is not { } row) return;
        _jumped = true;
        // later (the rows exist after a layout pass), and only while the list is still in the window: a page left (or a
        // window rebuilt on signing in) meanwhile has nothing to scroll
        UiThread.Post(DispatcherQueue, "opening the list at the playing song", () =>
        {
            if (!_list.IsLoaded || _list.XamlRoot is null) return;
            _list.ScrollIntoView(row, ScrollIntoViewAlignment.Leading);
            UiThread.Post(DispatcherQueue, "centring the playing song", () =>
            {
                if (!_list.IsLoaded || _list.XamlRoot is null || Ui.Descendant<ScrollViewer>(_list) is not { } scroller
                    || _list.ContainerFromItem(row) is not FrameworkElement { IsLoaded: true } item) return;
                double y = item.TransformToVisual(scroller).TransformPoint(new Windows.Foundation.Point(0, 0)).Y;
                scroller.ChangeView(null, Math.Max(0, scroller.VerticalOffset + y - (scroller.ViewportHeight - item.ActualHeight) / 2), null, disableAnimation: true);
            }, Microsoft.UI.Dispatching.DispatcherQueuePriority.Low);
        }, Microsoft.UI.Dispatching.DispatcherQueuePriority.Low);
    }

    /// <summary>The row of the song that plays: where the queue is in this context when the song is there (a song can be
    /// in a playlist twice), else its first row (shuffled, only the server knows which copy it is).</summary>
    private TrackRow? PlayingRow()
    {
        if (_music.Queue.Current is not { } current) return null;
        int at = _music.Queue.Pointer;
        if (at >= 0 && at < _rows.Count && _rows[at].Track.Id == current && _music.Queue.Order is PlaybackOrder.Default or PlaybackOrder.RepeatPlaylist or PlaybackOrder.RepeatTrack) return _rows[at];
        return _rows.FirstOrDefault(r => r.Track.Id == current);
    }

    /// <summary>Moves <paramref name="layer"/> (the page's tint) with the rows as they scroll. It runs on the compositor, so
    /// it keeps up with touch, the wheel and inertia without the UI thread.</summary>
    public void ScrollWith(UIElement layer)
    {
        bool done = false;
        _list.Loaded += (_, _) =>
        {
            if (done || Ui.Descendant<ScrollViewer>(_list) is not { } scroller) return;
            done = true;
            var scrolled = ElementCompositionPreview.GetScrollViewerManipulationPropertySet(scroller);
            ElementCompositionPreview.SetIsTranslationEnabled(layer, true);
            var visual = ElementCompositionPreview.GetElementVisual(layer);
            var follow = visual.Compositor.CreateExpressionAnimation("s.Translation.Y");
            follow.SetReferenceParameter("s", scrolled);
            visual.StartAnimation("Translation.Y", follow);
        };
    }

    /// <summary>Shows these songs. Rows that stay keep their place (and the list its scroll position): one song liked or
    /// removed changes one row, not thousands.</summary>
    public void SetIds(IReadOnlyList<string> ids)
    {
        _ids = [.. ids];
        var rows = new List<TrackRow>(ids.Count);
        int i = 0, place = -1;
        foreach (var id in ids)
        {
            place++;
            if (_music.Library.Track(id) is { } t)
                rows.Add(new TrackRow(t, _covers ? ++i : t.Number > 0 && ContextKind == "album" ? t.Number : ++i) { Place = place, Cover = _covers ? _music.CoverUrl(t.AlbumId, 96) : null });
        }
        if (ContextKind != "album") for (int k = 0; k < rows.Count; k++) rows[k].Index = k + 1;

        // the same songs (the same objects: a reloaded library has new ones) at the start and at the end stay
        var old = _rows;
        int prefix = 0, suffix = 0;
        while (prefix < old.Count && prefix < rows.Count && old[prefix].Track == rows[prefix].Track) prefix++;
        while (suffix < old.Count - prefix && suffix < rows.Count - prefix && old[old.Count - 1 - suffix].Track == rows[rows.Count - 1 - suffix].Track) suffix++;
        int removed = old.Count - prefix - suffix, added = rows.Count - prefix - suffix;
        if (removed + added > 64)
        {
            _rows = new ObservableCollection<TrackRow>(rows);
            _list.ItemsSource = _rows;
        }
        else
        {
            for (int k = 0; k < removed; k++) old.RemoveAt(prefix);
            for (int k = 0; k < added; k++) old.Insert(prefix + k, rows[prefix + k]);
            for (int k = 0; k < old.Count; k++) (old[k].Index, old[k].Place) = (rows[k].Index, rows[k].Place);
        }
        if (_columns is not null) _columns.Visibility = _rows.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        SyncState();
        JumpToPlaying(); // the songs may arrive after the page (a playlist read from the server)
    }

    public int Count => _rows.Count;

    private void SyncState()
    {
        string? current = _music.Queue.Current;
        bool here = _music.IsContext(ContextKind, ContextId) || ContextKind is "artist-popular" or "search";
        var playing = here && current is not null ? PlayingRow() : null; // one row, also of a song that is there twice
        foreach (var r in _rows) r.SetState(r == playing, _music.IsActive);
    }

    private void OnTrackChanged(Track t) { foreach (var r in _rows.Where(r => r.Track.Id == t.Id)) r.RefreshLike(); }

    private void Wire(ListViewBase sender, ContainerContentChangingEventArgs args)
    {
        if (args.ItemContainer.ContentTemplateRoot is not Grid root) return;
        if (!args.InRecycleQueue && args.ItemIndex < 14 && DateTime.UtcNow - _shownAt < TimeSpan.FromMilliseconds(600)) Motion.Stagger(args.ItemContainer, args.ItemIndex);
        // covers: downloaded by the app (Covers), set as a row comes into view, cleared when it is recycled
        if (_covers && root.FindName("Cover") is Image cover)
            Covers.Show(cover, args.InRecycleQueue ? null : (args.Item as TrackRow)?.Cover, (int)SonusValues.Size.SongCover);
        if (args.InRecycleQueue || root.Tag is "wired") return;
        root.Tag = "wired";
        if (root.FindName("LikeButton") is Button like)
            like.Click += async (s, _) => { if (((FrameworkElement)s).DataContext is TrackRow r) { Motion.Pop((UIElement)s); await _shell.Run(() => _music.SetLikedAsync(r.Track.Id, !r.Track.Liked)); } };
        if (root.FindName("MoreButton") is Button more)
            more.Click += (s, _) => { if (((FrameworkElement)s).DataContext is TrackRow r) ShowMenu(r, (FrameworkElement)s, null); };
    }

    /// <summary>Plays the list's context from that song.</summary>
    public void PlayFrom(TrackRow r)
    {
        var ids = _contextIds?.Invoke() ?? _ids;
        string kind = ContextKind == "artist-popular" ? "artist" : ContextKind;
        _music.PlayContext(kind, ContextId, r.Track.Id, ids: ids, index: r.Place);
    }

    private void ShowMenu(TrackRow r, FrameworkElement anchor, Windows.Foundation.Point? at)
    {
        var flyout = new MenuFlyout();
        Menus.Song(flyout.Items, _music, _shell, r.Track, PlaylistId, r.Place, _ids);
        flyout.ShouldConstrainToRootBounds = Testing.E2EChannel.Enabled || flyout.ShouldConstrainToRootBounds;
        if (at is { } p) flyout.ShowAt(anchor, new Microsoft.UI.Xaml.Controls.Primitives.FlyoutShowOptions { Position = p });
        else flyout.ShowAt(anchor);
    }

    private void OnDragged(ListViewBase sender, DragItemsCompletedEventArgs args)
    {
        if (args.DropResult == Windows.ApplicationModel.DataTransfer.DataPackageOperation.None || PlaylistId is null || args.Items.FirstOrDefault() is not TrackRow moved) return;
        int at = _rows.IndexOf(moved), from = moved.Place;
        int? before = at + 1 < _rows.Count ? _rows[at + 1].Place : null;
        var was = _ids;
        for (int k = 0; k < _rows.Count; k++) (_rows[k].Index, _rows[k].Place) = (k + 1, k);
        _ids = _rows.Select(r => r.Track.Id).ToList();
        if (at >= 0 && at != from) Reordered?.Invoke(was, from, before);
    }
}
