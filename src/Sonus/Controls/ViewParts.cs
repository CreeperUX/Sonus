using Sonus.Core;
using Sonus.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace Sonus.Controls;

/// <summary>What views need from the window.</summary>
public interface IShell
{
    /// <summary>"home", "album:al3", "playlist:x", "artist:y", "search:q", "genre:g", "shelf:recent", "lyrics", "settings".</summary>
    void Navigate(string route);
    void ShowToast(ToastMessage message);
    /// <summary>Runs a server request; a failure becomes a toast.</summary>
    Task Run(Func<Task> action);
    void ShowProperties(Track track);
    Task<string?> AskText(string title, string label, string value);
    Task<bool> Confirm(string title, string message, string action);
    /// <summary>The interface zoom (1 = 100 %).</summary>
    double Zoom { get; }
    void SetZoom(double zoom);
    /// <summary>Dark, light, or as Windows has it.</summary>
    ThemeChoice Theme { get; }
    void SetTheme(ThemeChoice theme);
    /// <summary>The page shown, as for <see cref="Navigate"/>.</summary>
    string Route { get; }
    /// <summary>Opens a page of the server's web client in the browser ("smart/…").</summary>
    void OpenWeb(string page);
    /// <summary>Newer versions on GitHub.</summary>
    Updates.UpdateService Updates { get; }
}

/// <summary>A page in the main panel. Subscriptions made with <see cref="On"/> end when the page is left.</summary>
public abstract class View : UserControl
{
    private readonly List<Action> _cleanups = [];
    protected View(MusicService music, IShell shell)
    {
        Music = music; Shell = shell;
        On(() => Brushes.Changed += ColourTints, () => Brushes.Changed -= ColourTints);
    }
    protected MusicService Music { get; }
    protected IShell Shell { get; }
    public virtual string Title => "";

    protected void On(Action subscribe, Action unsubscribe) { subscribe(); _cleanups.Add(unsubscribe); }

    public void Leave() { foreach (var c in _cleanups) c(); _cleanups.Clear(); OnLeave(); }
    protected virtual void OnLeave() { }

    // the tints of this page: worked out from the theme's panel colour, so they are painted anew when the theme changes
    private readonly List<(LinearGradientBrush Brush, Rgb Colour)> _tints = [];

    /// <summary>A page's tint in a colour (rule V2): the colour mixed into the panel's at the top, a deeper shade of it in the
    /// middle, the panel's by the bottom of the tint layer; in the light theme less of it, and of a dark cover a lighter one.</summary>
    protected Brush Tint(Rgb colour)
    {
        var brush = new LinearGradientBrush
        {
            StartPoint = new Windows.Foundation.Point(0, 0), EndPoint = new Windows.Foundation.Point(0, 1),
            GradientStops = { new GradientStop { Offset = 0 }, new GradientStop { Offset = SonusValues.Tint.Middle }, new GradientStop { Offset = 1 } },
        };
        _tints.Add((brush, colour));
        ColourTints();
        return brush;
    }

    private void ColourTints()
    {
        var panel = Ui.ToRgb(Brushes.Palette.Panel);
        var (topMix, middleMix) = Brushes.IsLight ? (SonusValues.Tint.TopMixLight, SonusValues.Tint.MiddleMixLight) : (SonusValues.Tint.TopMixDark, SonusValues.Tint.MiddleMixDark);
        foreach (var (brush, cover) in _tints)
        {
            var colour = Brushes.IsLight ? CoverTint.Lightened(cover, ArtworkColor.Brightness, SonusValues.Tint.LightMinLuminance) : cover;
            var (top, middle) = CoverTint.Stops(colour, panel, topMix, SonusValues.Tint.MiddleShade, middleMix);
            foreach (var (stop, c) in brush.GradientStops.Zip([top, middle, panel])) stop.Color = Ui.ToColor(c);
        }
    }

    private Border NewTint() => new() { Background = Tint(Ui.ToRgb(SonusValues.Tint.Neutral)), Height = SonusValues.Tint.Height, VerticalAlignment = VerticalAlignment.Top, IsHitTestVisible = false };

    /// <summary>The page body: a scroller with the page's tint behind the top of the content.</summary>
    protected (ScrollViewer Scroller, StackPanel Body, Border TintLayer) Scaffold(double padding = SonusValues.Space.PageEdge)
    {
        var tint = NewTint();
        var body = new StackPanel { Padding = new Thickness(padding, padding, padding, 32), Spacing = 18 };
        var grid = new Grid();
        grid.Children.Add(tint);
        grid.Children.Add(body);
        var scroller = new ScrollViewer { Content = grid, HorizontalScrollMode = ScrollMode.Disabled, VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
        Content = scroller;
        return (scroller, body, tint);
    }

    private Grid? _listPage;
    private double _listPadding;

    /// <summary>
    /// The body of a page that is mostly one long list of songs (an album, a playlist, a genre, search results). The list is
    /// the page's scroller, so only the rows on screen (and a screen or so around them) exist, even for thousands of songs;
    /// <c>Head</c> scrolls above the rows as the list's header, and the tint follows. Finish it with <see cref="ShowList"/>.
    /// </summary>
    protected (StackPanel Head, Border TintLayer) ListScaffold(double padding = SonusValues.Space.PageEdge)
    {
        var tint = NewTint();
        var head = new StackPanel { Spacing = 18, Padding = new Thickness(0, padding, 0, 0) };
        _listPage = new Grid();
        _listPage.Children.Add(tint);
        // the tint moves up with the rows: keep it inside the page
        _listPage.SizeChanged += (s, e) => ((Grid)s).Clip = new RectangleGeometry { Rect = new(0, 0, e.NewSize.Width, e.NewSize.Height) };
        _listPadding = padding;
        Content = _listPage;
        return (head, tint);
    }

    /// <summary>Puts the list (with <paramref name="head"/> above and <paramref name="foot"/> below its rows) in the page.</summary>
    protected void ShowList(TrackList list, StackPanel head, Border tint, UIElement? foot = null)
    {
        list.AsPage(head, foot, _listPadding);
        _listPage!.Children.Add(list);
        list.ScrollWith(tint);
    }

    /// <summary>Tints the page from an album's cover, once its colour is known: the colour fades in over the neutral one
    /// (foobar2k's .6 s), moving with the page.</summary>
    protected async void TintFrom(Border layer, string? albumId)
    {
        if (await ArtworkColor.GetAsync(Music.CoverUrl(albumId, 64)) is not { } c) return;
        var over = new Border { Background = Tint(c), Opacity = Motion.Enabled ? 0 : 1 };
        Motion.OpacityFade(over, Motion.Tint);
        layer.Child = over;
        UiThread.Post(over.DispatcherQueue, "the page tint", () => over.Opacity = 1, Microsoft.UI.Dispatching.DispatcherQueuePriority.Low);
    }
}

/// <summary>Cards (album, playlist, artist) and shelves of them.</summary>
public static class Cards
{
    public static (string Title, string Subtitle, string? Cover, bool Circle, string Glyph) Describe(MusicService music, CardRef r)
    {
        switch (r.Type)
        {
            case "album":
                var a = music.Library.Album(r.Id);
                return (a?.Title ?? "", a is null ? "" : $"{a.Year} · {a.Artist}", music.CoverUrl(r.Id), false, Glyphs.Album);
            case "artist":
                var ar = music.Library.Artist(r.Id);
                return (ar?.Name ?? "", "艺人", music.CoverUrl(ar?.AlbumIds.FirstOrDefault()), true, Glyphs.Artist);
            case "track":
                var t = music.Library.Track(r.Id);
                return (t?.Title ?? "", t?.Artist ?? "", music.CoverUrl(t?.AlbumId), false, Glyphs.Music);
            default:
                var p = music.Playlist(r.Id);
                return (p?.Name ?? "", p is null ? "" : $"{KindOf(p)} · {p.Owner}", PlaylistCover(music, p), false, Glyphs.Playlist);
        }
    }

    /// <summary>What a playlist is called: "歌单", "智能歌单" (its songs follow rules, rule L9), "音乐库".</summary>
    public static string KindOf(Playlist p) => p.Kind == PlaylistKind.Library ? "音乐库" : p.IsSmart ? "智能歌单" : "歌单";

    public static string? PlaylistCover(MusicService music, Playlist? p) =>
        p is null || p.Kind is PlaylistKind.Liked or PlaylistKind.Library ? null : music.CoverUrl(p.Entries.Select(id => music.Library.Track(id)?.AlbumId).FirstOrDefault(a => a is not null));

    // The covers of the liked songs and of the library, and their pages' tints: pictures, so the same in both themes, as the
    // web client's (docs/experience/values.json does not have them).
    private static readonly Rgb LikedDark = new(0x8a, 0x62, 0x00), LikedPale = new(0xff, 0xe0, 0x8a), LibraryDark = new(0x2c, 0x3a, 0x42), LibraryPale = new(0x5f, 0x7b, 0x88), OnLibrary = new(0xe8, 0xee, 0xf0);
    public static readonly Rgb LikedTint = LikedDark, LibraryTint = new(0x3c, 0x4f, 0x59);

    /// <summary>Liked songs and the library show a gradient and a glyph, not art (foobar2k's special covers).</summary>
    public static void Decorate(Artwork art, Playlist? p)
    {
        if (p?.Kind == PlaylistKind.Liked) art.Special([Ui.ToColor(LikedDark), SonusValues.Dark.Accent, Ui.ToColor(LikedPale)], Glyphs.HeartFill, SonusValues.Dark.OnAccent);
        else if (p?.Kind == PlaylistKind.Library) art.Special([Ui.ToColor(LibraryDark), Ui.ToColor(LibraryPale)], Glyphs.Library, Ui.ToColor(OnLibrary));
    }

    public static string RouteOf(CardRef r) => $"{r.Type}:{r.Id}";

    // a card's plate reaches past its cover by this much on each side; the covers are the shared gap apart
    private const double Edge = 10, Gap = SonusValues.Space.CardGap - 2 * Edge;

    /// <summary>A card: art, title, subtitle; a Play button appears on hover (always there for keyboard and screen readers).</summary>
    public static FrameworkElement Card(MusicService music, IShell shell, CardRef r, double size = SonusValues.Size.Card)
    {
        var (title, subtitle, cover, circle, glyph) = Describe(music, r);
        var art = new Artwork(size, circle, glyph, SonusValues.Corner.Panel) { Url = cover };
        if (r.Type == "playlist") Decorate(art, music.Playlist(r.Id));
        var play = Ui.PlayButton($"播放 {title}", (_, _) => music.TogglePlayContext(r.Type, r.Id), 44);
        play.HorizontalAlignment = HorizontalAlignment.Right; play.VerticalAlignment = VerticalAlignment.Bottom; play.Margin = new Thickness(0, 0, 8, 8);
        Motion.Reveal(play, music.IsContext(r.Type, r.Id));
        Ui.SetPlaying(play, music.IsContextPlaying(r.Type, r.Id), title);
        var artBox = new Grid { Width = size, Height = size };
        artBox.Children.Add(art); artBox.Children.Add(play);
        var titleText = Ui.Text(title, "CardTitleStyle");
        if (music.IsContext(r.Type, r.Id)) titleText.Foreground = Ui.Brush("AccentTextOnWindowBrush");
        var text = Ui.Column(2, titleText, Ui.Text(subtitle, "MutedOnPageStyle"));
        var open = new Button
        {
            Content = Ui.Column(10, artBox, text), Padding = new Thickness(Edge), Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent),
            BorderThickness = new Thickness(0), CornerRadius = new CornerRadius(SonusValues.Corner.Panel), HorizontalContentAlignment = HorizontalAlignment.Left, Width = size + 2 * Edge,
        };
        open.Resources["ButtonBackgroundPointerOver"] = Ui.Brush("HoverBrush");
        open.Resources["ButtonBackgroundPressed"] = Ui.Brush("HoverBrush");
        AutomationProperties.SetName(open, title);
        open.Click += (_, _) => shell.Navigate(RouteOf(r));
        var root = new Grid { ContextFlyout = Ui.LazyMenu(menu => Menus.Card(menu, music, shell, r.Type, r.Id)) };
        root.Children.Add(open);
        // the Play button sits over the card's art, outside the card button (a button in a button is not reachable)
        var overlay = new Grid { Width = size, Height = size, Margin = new Thickness(Edge), HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Top };
        artBox.Children.Remove(play); overlay.Children.Add(play); root.Children.Add(overlay);
        root.PointerEntered += (_, _) => { Motion.Reveal(play, true); Motion.Lift(art, true); };
        root.PointerExited += (_, _) => { Motion.Reveal(play, music.IsContext(r.Type, r.Id) || play.FocusState != FocusState.Unfocused); Motion.Lift(art, false); };
        play.GotFocus += (_, _) => Motion.Reveal(play, true);
        play.LostFocus += (_, _) => Motion.Reveal(play, music.IsContext(r.Type, r.Id));
        void Sync() { Ui.SetPlaying(play, music.IsContextPlaying(r.Type, r.Id), title); titleText.Foreground = music.IsContext(r.Type, r.Id) ? Ui.Brush("AccentTextOnWindowBrush") : Ui.Brush("TextPrimaryBrush"); }
        root.Loaded += (_, _) => music.PlayerChanged += Sync;
        root.Unloaded += (_, _) => music.PlayerChanged -= Sync;
        return root;
    }

    /// <summary>A titled row of cards, with "显示全部" when there are more.</summary>
    public static FrameworkElement Shelf(MusicService music, IShell shell, string title, IReadOnlyList<CardRef> refs, string? more = null, int limit = 12)
    {
        var head = new Grid();
        head.Children.Add(Ui.Text(title, "SectionTitleStyle"));
        if (more is not null && refs.Count > 0)
        {
            var all = Ui.Link("显示全部", () => shell.Navigate(more), SonusValues.FontSize.Secondary, Ui.Brush("MutedOnWindowBrush"), bold: true);
            AutomationProperties.SetName(all, $"显示全部：{title}");
            all.HorizontalAlignment = HorizontalAlignment.Right; all.VerticalAlignment = VerticalAlignment.Center;
            head.Children.Add(all);
        }
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = Gap, Margin = new Thickness(-Edge, 0, 0, 0) };
        int index = 0;
        foreach (var r in refs.Take(limit)) { var card = Card(music, shell, r); Motion.Stagger(card, index++); row.Children.Add(card); }
        var scroller = new ScrollViewer { Content = row, HorizontalScrollMode = ScrollMode.Enabled, HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, VerticalScrollMode = ScrollMode.Disabled, VerticalScrollBarVisibility = ScrollBarVisibility.Disabled };
        var shelf = Ui.Column(8, head, scroller);
        AutomationProperties.SetName(shelf, title);
        shelf.Visibility = refs.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        return shelf;
    }

    /// <summary>A wrapping grid of cards (show-all pages, an artist's releases, search results by kind). Only the cards in
    /// view (and a screen or so around) are built: "最近添加" of a large library is every album.</summary>
    public static FrameworkElement Grid(MusicService music, IShell shell, IEnumerable<CardRef> refs)
    {
        var grid = Ui.Repeater<CardRef>(new UniformGridLayout { MinItemWidth = SonusValues.Size.Card + 2 * Edge, MinItemHeight = 250, MinColumnSpacing = Gap, MinRowSpacing = 0 }, r => Card(music, shell, r), stagger: true);
        grid.Margin = new Thickness(-Edge, 0, 0, 0);
        grid.ItemsSource = refs.ToList();
        return grid;
    }
}

/// <summary>The big header of an album, a playlist or an artist: art, kind, title, a line of facts.</summary>
public static class Hero
{
    public static Grid Build(string kind, string title, IEnumerable<UIElement> meta, Artwork? art, string? description = null)
    {
        // only reserve the art column and gap when there is art; otherwise the title aligns flush left with the actions below
        var g = new Grid { ColumnSpacing = art is not null ? 24 : 0, Margin = new Thickness(0, 24, 0, 4) };
        if (art is not null)
        {
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            art.Shadow = new ThemeShadow();
            art.Translation = new System.Numerics.Vector3(0, 0, 24);
            Motion.ScaleIn(art, 0.9f); // the cover comes forward as the page fades in
            g.Children.Add(art);
        }
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        var text = new StackPanel { VerticalAlignment = VerticalAlignment.Bottom, Spacing = 8 };
        text.Children.Add(Ui.Text(kind, size: SonusValues.FontSize.Secondary, foreground: Ui.Brush("TextPrimaryBrush"), bold: true));
        var heading = Ui.Text(title, "HeroTitleStyle");
        AutomationProperties.SetHeadingLevel(heading, AutomationHeadingLevel.Level1);
        text.Children.Add(heading);
        if (!string.IsNullOrWhiteSpace(description)) { var d = Ui.Text(description!, "MutedOnPageStyle"); d.TextWrapping = TextWrapping.Wrap; d.MaxLines = 2; text.Children.Add(d); }
        var line = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
        bool first = true;
        foreach (var m in meta)
        {
            if (!first) line.Children.Add(Ui.Text("·", "MutedOnPageStyle"));
            line.Children.Add(m); first = false;
        }
        text.Children.Add(line);
        Grid.SetColumn(text, art is not null ? 1 : 0);
        g.Children.Add(text);
        return g;
    }

    public static TextBlock Fact(string text, bool strong = false) => Ui.Text(text, size: SonusValues.FontSize.Secondary, foreground: Ui.Brush(strong ? "TextPrimaryBrush" : "MutedOnWindowBrush"), bold: strong);

    /// <summary>Play / pause, shuffle, and "more" for a context.</summary>
    public static StackPanel Actions(MusicService music, string kind, string id, string name, MenuFlyout? more, Action<Action> keepInSync)
    {
        var play = Ui.PlayButton($"播放 {name}", (_, _) => music.TogglePlayContext(kind, id));
        play.Name = "PagePlay";
        var shuffle = Ui.IconButton(Glyphs.Shuffle, $"随机播放 {name}", (_, _) => music.PlayContext(kind, id, shuffle: true), 48, 20);
        Motion.Press(shuffle);
        var row = Ui.Row(16, play, shuffle);
        if (more is not null)
        {
            var m = Ui.IconButton(Glyphs.More, $"{name} 的更多选项", null, 48, 20);
            m.Flyout = more;
            Motion.Press(m);
            row.Children.Add(m);
        }
        row.Margin = new Thickness(0, 8, 0, 4);
        void Sync() => Ui.SetPlaying(play, music.IsContextPlaying(kind, id), name);
        Sync();
        keepInSync(Sync);
        return row;
    }
}

/// <summary>Filter chips (single choice; choosing the chosen one again clears it).</summary>
public sealed class Chips : StackPanel
{
    private readonly List<ToggleButton> _buttons = [];
    public string? Value { get; private set; }
    public event Action<string?>? Changed;

    public Chips(string label, IEnumerable<(string Value, string Label)> options, string? value = null)
    {
        Orientation = Orientation.Horizontal; Spacing = 8; Value = value;
        AutomationProperties.SetName(this, label);
        foreach (var (v, l) in options)
        {
            var b = new ToggleButton { Content = l, Style = Ui.Style("ChipStyle"), IsChecked = v == value, Tag = v };
            Ui.QuietChecked(b, Ui.Brush("TextPrimaryBrush"), Ui.Brush("PanelBrush")); // the chosen chip: light, as in foobar2k
            b.Resources["ToggleButtonBackgroundPointerOver"] = Ui.Brush("RaisedHiBrush");
            b.Resources["ToggleButtonBackgroundPressed"] = Ui.Brush("RaisedHiBrush");
            b.Resources["ToggleButtonForegroundPointerOver"] = Ui.Brush("TextPrimaryBrush");
            b.Resources["ToggleButtonForegroundPressed"] = Ui.Brush("TextPrimaryBrush");
            Motion.Press(b);
            b.Click += (_, _) =>
            {
                Value = b.IsChecked == true ? v : null;
                foreach (var o in _buttons) o.IsChecked = (string)o.Tag == Value;
                Changed?.Invoke(Value);
            };
            _buttons.Add(b);
            Children.Add(b);
        }
    }
}
