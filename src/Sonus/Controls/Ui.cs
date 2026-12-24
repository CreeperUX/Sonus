using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Sonus.Core;
using Windows.UI;

namespace Sonus.Controls;

/// <summary>Segoe Fluent Icons code points used across the app.</summary>
public static class Glyphs
{
    public const string Play = "", Pause = "", Next = "", Previous = "", Shuffle = "", Repeat = "", RepeatOne = "";
    public const string Volume = "", Mute = "", Heart = "", HeartFill = "", More = "", Home = "", Search = "";
    public const string Settings = "", Library = "", Queue = "", Lyrics = "", Speaker = "", Back = "", Add = "";
    public const string Delete = "", Edit = "", Info = "", Album = "", Artist = "", Music = "", Radio = "";
    public const string Close = "", Panel = "", Browse = "", Filter = "", Clock = "", Equalizer = "", SignOut = "";
    public const string Error = "";
    public const string Refresh = "", Download = "";
    public const string Devices = "", Headphones = "";
    public const string External = ""; // opens a page in the browser
    public const string Playlist = "", Folder = "", Sort = "", Expand = "";
}

/// <summary>Small factories so views read as layout, not property plumbing.</summary>
public static class Ui
{
    /// <summary>A colour of the theme that is on, as a brush that changes with the theme (<see cref="Brushes"/>).</summary>
    public static Brush Brush(string key) => Brushes.Of(key);
    public static Style Style(string key) => (Style)Application.Current.Resources[key];
    public static Color ToColor(Rgb c) => Color.FromArgb(255, c.R, c.G, c.B);
    public static Rgb ToRgb(Color c) => new(c.R, c.G, c.B);

    /// <summary>A control's own brush for lightweight-styling <paramref name="keys"/> (hover, pressed colours) that follow
    /// some state, starting as the colour of the app brush <paramref name="like"/>. A visual state looks its resource up
    /// when it is entered, so a new Resources[key] does not show while the pointer rests on the control (the pill clicked
    /// to reconnect would stay red under it); recolouring this brush shows at once. Whoever keeps it recolours it when the
    /// theme changes, too (<see cref="Brushes.Changed"/>).</summary>
    public static SolidColorBrush OwnBrush(FrameworkElement e, string like, params string[] keys)
    {
        var b = new SolidColorBrush(Brushes.Of(like).Color);
        foreach (var k in keys) e.Resources[k] = b;
        return b;
    }

    /// <summary>Recolours a brush from <see cref="OwnBrush"/> to the colour of the app brush <paramref name="like"/>.</summary>
    public static void Recolor(SolidColorBrush own, string like) => own.Color = Brushes.Of(like).Color;

    /// <summary>An icon (the kit's, KitIcon) in a colour of its own.</summary>
    public static KitIcon Icon(string glyph, double size = 16, Brush? foreground = null) => new(glyph, size) { Foreground = foreground ?? Brush("TextSecondaryBrush") };

    /// <summary>Changes a button's icon; <paramref name="pop"/> makes the new one swell in (Play becoming Pause).</summary>
    public static void SetIcon(ContentControl c, string glyph, bool pop = false)
    {
        var icon = c.Content as KitIcon ?? (c.Content as Panel)?.Children.OfType<KitIcon>().FirstOrDefault();
        if (icon is null) { c.Content = new KitIcon(glyph, c.FontSize); return; }
        if (icon.Glyph == glyph) return;
        icon.Glyph = glyph;
        if (pop) Motion.Pop(icon, 1.22f);
    }

    /// <summary>A note with an icon before it (sign-in notes, warnings), its text wrapping beside the icon. Muted, or in
    /// <paramref name="foreground"/> (WarnBrush for a warning).</summary>
    public static Grid Note(string glyph, string text, Brush? foreground = null)
    {
        var g = new Grid { ColumnSpacing = 8 };
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        g.ColumnDefinitions.Add(new ColumnDefinition());
        var icon = Icon(glyph, 14, foreground);
        icon.VerticalAlignment = VerticalAlignment.Top; icon.Margin = new Thickness(0, 2, 0, 0);
        var t = Text(text, "MutedTextStyle", foreground: foreground);
        t.TextWrapping = TextWrapping.Wrap;
        Grid.SetColumn(t, 1);
        g.Children.Add(icon); g.Children.Add(t);
        return g;
    }

    public static TextBlock Text(string text, string? style = null, double? size = null, Brush? foreground = null, bool bold = false)
    {
        var t = new TextBlock { Text = text, TextTrimming = TextTrimming.CharacterEllipsis };
        if (style is not null) t.Style = Style(style);
        if (size is { } s) t.FontSize = s;
        if (foreground is not null) t.Foreground = foreground;
        if (bold) t.FontWeight = Microsoft.UI.Text.FontWeights.Bold;
        return t;
    }

    /// <summary>A round icon button with an accessible name and a tooltip.</summary>
    public static Button IconButton(string glyph, string name, RoutedEventHandler? click = null, double size = 36, double glyphSize = 16)
    {
        var b = new Button { Style = Style("IconButtonStyle"), Content = new KitIcon(glyph, glyphSize), Width = size, Height = size, CornerRadius = new CornerRadius(size / 2), FontSize = glyphSize };
        AutomationProperties.SetName(b, name);
        ToolTipService.SetToolTip(b, name);
        if (click is not null) b.Click += click;
        return b;
    }

    /// <summary>A pill-shaped button on a raised plate. <paramref name="onCard"/>: on a card, which has that colour itself: a
    /// lighter (in the light theme, darker) plate and a line round it.</summary>
    public static Button PillButton(object content, string? name = null, bool onCard = false)
    {
        var b = new Button { Content = content, Style = Style("PillButtonStyle") };
        string under = onCard ? "SurfaceHoverBrush" : "RaisedHiBrush";
        foreach (var key in new[] { "ButtonBackgroundPointerOver", "ButtonBackgroundPressed" }) b.Resources[key] = Brush(under);
        if (onCard)
        {
            b.Background = Brush("RaisedHiBrush"); b.BorderBrush = Brush("LineBrush"); b.BorderThickness = new Thickness(1);
            foreach (var key in new[] { "ButtonBorderBrushPointerOver", "ButtonBorderBrushPressed" }) b.Resources[key] = Brush("LineBrush");
        }
        if (name is not null) AutomationProperties.SetName(b, name);
        return b;
    }

    /// <summary>Checked shows as an amber glyph, not a filled button (lightweight styling of the toggle's template); the icon
    /// toggles are all on the top bar and the playback bar.</summary>
    public static void QuietChecked(ToggleButton b, Brush? background = null, Brush? foreground = null)
    {
        var clear = new SolidColorBrush(Microsoft.UI.Colors.Transparent);
        b.Resources["ToggleButtonBackgroundChecked"] = background ?? clear;
        b.Resources["ToggleButtonBackgroundCheckedPointerOver"] = background ?? Brush("HoverBrush");
        b.Resources["ToggleButtonBackgroundCheckedPressed"] = background ?? Brush("HoverBrush");
        b.Resources["ToggleButtonBorderBrushChecked"] = clear;
        b.Resources["ToggleButtonBorderBrushCheckedPointerOver"] = clear;
        b.Resources["ToggleButtonBorderBrushCheckedPressed"] = clear;
        foreach (var k in new[] { "ToggleButtonForegroundChecked", "ToggleButtonForegroundCheckedPointerOver", "ToggleButtonForegroundCheckedPressed" })
            b.Resources[k] = foreground ?? Brush("AccentTextOnWindowBrush");
    }

    /// <param name="dot">Marks "on" with a dot under the icon as well as the amber (foobar2k's media toggles).</param>
    public static ToggleButton IconToggle(string glyph, string name, double size = 36, bool dot = false, double glyphSize = 16)
    {
        var icon = new KitIcon(glyph, glyphSize);
        var b = new ToggleButton { Style = Style("IconToggleStyle"), Width = size, Height = size, CornerRadius = new CornerRadius(size / 2), FontSize = glyphSize, Padding = new Thickness(0) };
        if (dot)
        {
            var mark = new Microsoft.UI.Xaml.Shapes.Ellipse { Width = 4, Height = 4, Fill = Brush("AccentMarkBrush"), HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Bottom, Margin = new Thickness(0, 0, 0, -1), Opacity = 0 };
            Motion.OpacityFade(mark);
            b.Content = new Grid { Width = size, Height = size, Children = { icon, mark } };
            b.RegisterPropertyChangedCallback(ToggleButton.IsCheckedProperty, (_, _) => mark.Opacity = b.IsChecked == true ? 1 : 0);
        }
        else b.Content = icon;
        QuietChecked(b);
        AutomationProperties.SetName(b, name);
        ToolTipService.SetToolTip(b, name);
        return b;
    }

    /// <summary>The amber Play / Pause button of pages and cards.</summary>
    public static Button PlayButton(string name, RoutedEventHandler click, double size = 56)
    {
        var b = new Button { Style = Style("PlayButtonStyle"), Content = new KitIcon(Glyphs.Play, size * 0.4), Width = size, Height = size, CornerRadius = new CornerRadius(size / 2), FontSize = size * 0.4 };
        AutomationProperties.SetName(b, name);
        ToolTipService.SetToolTip(b, name);
        b.Click += click;
        Motion.Press(b);
        return b;
    }

    public static void SetPlaying(Button b, bool playing, string name)
    {
        SetIcon(b, playing ? Glyphs.Pause : Glyphs.Play, pop: true);
        string label = (playing ? "暂停 " : "播放 ") + name;
        AutomationProperties.SetName(b, label);
        ToolTipService.SetToolTip(b, label);
    }

    public static StackPanel Row(double spacing = 8, params UIElement[] children)
    {
        var p = new StackPanel { Orientation = Orientation.Horizontal, Spacing = spacing };
        foreach (var c in children) p.Children.Add(c);
        return p;
    }

    public static StackPanel Column(double spacing = 8, params UIElement[] children)
    {
        var p = new StackPanel { Spacing = spacing };
        foreach (var c in children) p.Children.Add(c);
        return p;
    }

    /// <summary>Which way a link's room to click reaches past its text: both, or away from another link right below or above it.</summary>
    public enum Reach { Both, Up, Down }

    /// <summary>A quiet text link (artist and album names). It takes the room of its text, but can be clicked over the least
    /// size a target has (28 × 28): past its text above and below, and after a short name.</summary>
    public static HyperlinkButton Link(string text, Action click, double size = SonusValues.FontSize.Secondary, Brush? foreground = null, bool bold = false, Reach reach = Reach.Both)
    {
        var l = new HyperlinkButton
        {
            Content = new TextBlock { Text = text, TextTrimming = TextTrimming.CharacterEllipsis, FontSize = size, FontWeight = bold ? Microsoft.UI.Text.FontWeights.Bold : Microsoft.UI.Text.FontWeights.Normal },
            Foreground = foreground ?? Brush("TextSecondaryBrush"), MinHeight = 0,
        };
        double more = Math.Max(0, SonusValues.Size.MinTarget - Math.Floor(size * 1.3)); // (a line of text is at least 1.3 × its size high)
        var (up, down) = reach switch { Reach.Up => (more, 0.0), Reach.Down => (0.0, more), _ => (Math.Ceiling(more / 2), Math.Ceiling(more / 2)) };
        void Extend(double after) { l.Padding = new Thickness(0, up, after, down); l.Margin = new Thickness(0, -up, -after, -down); }
        Extend(0);
        // (the text's width is known once it is laid out, and changes with the song in the playback bar)
        ((TextBlock)l.Content).SizeChanged += (_, e) => Extend(e.NewSize.Width > 0 ? Math.Ceiling(Math.Max(0, SonusValues.Size.MinTarget - e.NewSize.Width)) : 0);
        // it lights up as text, without a plate
        foreach (var key in new[] { "HyperlinkButtonBackgroundPointerOver", "HyperlinkButtonBackgroundPressed" }) l.Resources[key] = new SolidColorBrush(Microsoft.UI.Colors.Transparent);
        AutomationProperties.SetName(l, text);
        l.Click += (_, _) => click();
        return l;
    }

    public static void Name(FrameworkElement e, string name) => AutomationProperties.SetName(e, name);

    private static DataTemplate? _host;
    /// <summary>The element an <see cref="ItemsRepeater"/> recycles: an empty presenter, filled in code.</summary>
    private static DataTemplate Host => _host ??= (DataTemplate)Microsoft.UI.Xaml.Markup.XamlReader.Load(
        "<DataTemplate xmlns=\"http://schemas.microsoft.com/winfx/2006/xaml/presentation\"><ContentPresenter HorizontalContentAlignment=\"Stretch\" VerticalContentAlignment=\"Stretch\"/></DataTemplate>");

    /// <summary>
    /// A list or grid of items whose elements <paramref name="make"/> builds in code, only for the items in view and a screen or
    /// so around them, inside whatever scrolls (a library of thousands of albums must not mean thousands of cards).
    /// <paramref name="prepared"/> and <paramref name="cleared"/> are told when an element comes and goes.
    /// </summary>
    /// <param name="stagger">The elements shown when it first appears come in one after another (a page's cards).</param>
    public static ItemsRepeater Repeater<T>(Layout layout, Func<T, FrameworkElement> make, Action<FrameworkElement>? prepared = null, Action<FrameworkElement>? cleared = null, bool stagger = false)
    {
        var r = new ItemsRepeater { Layout = layout, ItemTemplate = Host };
        var shown = DateTime.MaxValue;
        r.Loaded += (_, _) => shown = DateTime.UtcNow;
        r.ElementPrepared += (s, e) =>
        {
            var el = make((T)s.ItemsSourceView.GetAt(e.Index));
            ((ContentPresenter)e.Element).Content = el;
            if (stagger && (shown == DateTime.MaxValue || DateTime.UtcNow - shown < TimeSpan.FromMilliseconds(600))) Motion.Stagger(el, e.Index);
            prepared?.Invoke(el);
        };
        r.ElementClearing += (_, e) =>
        {
            var host = (ContentPresenter)e.Element;
            if (host.Content is FrameworkElement el) cleared?.Invoke(el);
            host.Content = null;
        };
        return r;
    }

    /// <summary>The first element of that type below <paramref name="root"/> (a control's own scroller, say).</summary>
    public static T? Descendant<T>(DependencyObject root) where T : DependencyObject
    {
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(root); i++)
        {
            var child = VisualTreeHelper.GetChild(root, i);
            if (child is T found) return found;
            if (Descendant<T>(child) is { } deeper) return deeper;
        }
        return null;
    }

    /// <summary>Tells when the person scrolls (the wheel, touch, the keys, the scroll bar), not when the app does.</summary>
    public static void OnScrolledByHand(ScrollViewer scroller, Action scrolled)
    {
        bool bar = false; // the scroll bar is held
        scroller.AddHandler(UIElement.PointerWheelChangedEvent, new Microsoft.UI.Xaml.Input.PointerEventHandler((_, _) => scrolled()), true);
        // touch, a pen or a touchpad moves the content itself. ChangeView does not raise this, animated or not (WinUI's own
        // ScrollViewerIntegrationTests::ValidateDMStartedAndCompletedEvents holds it to that), nor do the wheel and the keys.
        scroller.DirectManipulationStarted += (_, _) => scrolled();
        scroller.AddHandler(UIElement.KeyDownEvent, new Microsoft.UI.Xaml.Input.KeyEventHandler((_, e) =>
        {
            if (e.Key is Windows.System.VirtualKey.Up or Windows.System.VirtualKey.Down or Windows.System.VirtualKey.PageUp or Windows.System.VirtualKey.PageDown
                or Windows.System.VirtualKey.Home or Windows.System.VirtualKey.End or Windows.System.VirtualKey.Tab) scrolled();
        }), true);
        scroller.AddHandler(UIElement.PointerPressedEvent, new Microsoft.UI.Xaml.Input.PointerEventHandler((_, e) =>
        {
            bar = false;
            for (var at = e.OriginalSource as DependencyObject; at is not null && at != scroller && !bar; at = VisualTreeHelper.GetParent(at)) bar = at is ScrollBar;
            if (bar) scrolled();
        }), true);
        void Released(object s, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e) => bar = false;
        scroller.AddHandler(UIElement.PointerReleasedEvent, new Microsoft.UI.Xaml.Input.PointerEventHandler(Released), true);
        scroller.AddHandler(UIElement.PointerCaptureLostEvent, new Microsoft.UI.Xaml.Input.PointerEventHandler(Released), true);
        scroller.ViewChanged += (_, _) => { if (bar) scrolled(); };
    }

    /// <summary>A flyout menu item.</summary>
    public static MenuFlyoutItem Item(string text, string glyph, Action click, bool enabled = true)
    {
        var i = new MenuFlyoutItem { Text = text, Icon = KitIcon.Element(glyph), IsEnabled = enabled };
        i.Click += (_, _) => click();
        return i;
    }

    /// <summary>A menu that is put together each time it opens: a list has hundreds of rows, and what a menu offers changes.</summary>
    public static MenuFlyout LazyMenu(Action<IList<MenuFlyoutItemBase>> fill)
    {
        var menu = new MenuFlyout();
        menu.Items.Add(new MenuFlyoutSeparator()); // (an empty one would not open)
        menu.Opening += (_, _) => { menu.Items.Clear(); fill(menu.Items); };
        return menu;
    }

    /// <summary>Gives a ContentDialog the app's colours, and the window's theme for as long as it is open: it is not inside the
    /// window's content, so it would have Windows' theme when another is chosen.</summary>
    public static ContentDialog ThemeDialog(ContentDialog d)
    {
        if (d.XamlRoot?.Content is FrameworkElement root)
        {
            void Follow(FrameworkElement? sender = null, object? args = null) => d.RequestedTheme = root.ActualTheme;
            Follow();
            d.Opened += (_, _) => { root.ActualThemeChanged += Follow; Follow(); };
            d.Closed += (_, _) => root.ActualThemeChanged -= Follow;
        }
        d.Background = Brush("PanelBrush"); // the buttons' row
        d.BorderBrush = Brush("LineBrush");
        d.Resources["ContentDialogBackground"] = Brush("PanelBrush");
        d.Resources["ContentDialogTopOverlay"] = Brush("ToastBrush"); // what it says
        d.Resources["ContentDialogBorderBrush"] = Brush("LineBrush");
        d.Resources["ContentDialogSeparatorBorderBrush"] = Brush("LineBrush");
        return d;
    }
}

/// <summary>Album art (or an artist's picture) in a rounded or round frame, with a glyph while it loads or when there is none.</summary>
public sealed class Artwork : Grid
{
    private readonly Image _image = new() { Stretch = Stretch.UniformToFill };
    private readonly KitIcon _placeholder;
    private string? _url;

    public Artwork(double size, bool circle = false, string glyph = Glyphs.Music, double radius = SonusValues.Corner.SmallCover)
    {
        Width = size; Height = size;
        CornerRadius = new CornerRadius(circle ? size / 2 : radius);
        Background = Ui.Brush("RaisedBrush");
        _placeholder = Ui.Icon(glyph, Math.Max(14, size * 0.36), Ui.Brush("TextTertiaryBrush"));
        _placeholder.HorizontalAlignment = HorizontalAlignment.Center;
        _placeholder.VerticalAlignment = VerticalAlignment.Center;
        Children.Add(_placeholder);
        Children.Add(_image);
        _image.Opacity = 0;
        _image.OpacityTransition = new ScalarTransition { Duration = Motion.Control };
        IsHitTestVisible = false;
    }

    /// <summary>The art arrived: it fades in over the placeholder (art already decoded is there at once, no fade).</summary>
    private void Shown(bool instant)
    {
        if (instant)
        {
            var fade = _image.OpacityTransition;
            _image.OpacityTransition = null;
            _image.Opacity = 1;
            _image.OpacityTransition = fade;
        }
        else _image.Opacity = 1;
        _placeholder.Visibility = Visibility.Collapsed;
    }

    /// <summary>Shows a special tile (liked songs, the library): a diagonal gradient of these colours and a glyph instead of
    /// art.</summary>
    public void Special(Color[] gradient, string glyph, Color foreground)
    {
        var brush = new LinearGradientBrush { StartPoint = new Windows.Foundation.Point(0, 0), EndPoint = new Windows.Foundation.Point(1, 1) };
        // foobar2k's liked cover: dark gold, the amber at 55 %, pale gold
        for (int i = 0; i < gradient.Length; i++)
            brush.GradientStops.Add(new GradientStop { Color = gradient[i], Offset = gradient.Length == 3 && i == 1 ? 0.55 : (double)i / (gradient.Length - 1) });
        Background = brush;
        _placeholder.Glyph = glyph;
        _placeholder.Foreground = new SolidColorBrush(foreground);
        _placeholder.Visibility = Visibility.Visible;
        _url = null;
        Covers.Show(_image, null, 0);
    }

    public string? Url
    {
        get => _url;
        set
        {
            if (_url == value) return;
            _url = value;
            _placeholder.Visibility = Visibility.Visible;
            _image.Opacity = 0;
            // the app downloads it (Covers), not XAML: songs streaming from the same server cannot hold it up
            Covers.Show(_image, value, (int)Math.Min(1024, double.IsNaN(Width) ? 600 : Width), (ok, instant) => { if (ok && _url == value) Shown(instant); });
        }
    }
}

/// <summary>A colour from an image (the average of a small copy), for page tints (rule V2). Cached per URL.</summary>
public static class ArtworkColor
{
    private static readonly Dictionary<string, Task<Rgb?>> Cache = [];

    /// <summary>How the brightness of a cover's colour is reckoned.</summary>
    public static readonly Brightness Brightness = new(SonusValues.Tint.LuminanceRed, SonusValues.Tint.LuminanceGreen, SonusValues.Tint.LuminanceBlue);

    public static Task<Rgb?> GetAsync(string? url)
    {
        if (url is null) return Task.FromResult<Rgb?>(null);
        if (!Cache.TryGetValue(url, out var task)) Cache[url] = task = Sample(url);
        return task;
    }

    private static async Task<Rgb?> Sample(string url)
    {
        try
        {
            if (await Covers.BytesAsync(url) is not { } bytes) return null;
            using var stream = new Windows.Storage.Streams.InMemoryRandomAccessStream();
            await stream.WriteAsync(System.Runtime.InteropServices.WindowsRuntime.WindowsRuntimeBufferExtensions.AsBuffer(bytes));
            stream.Seek(0);
            var decoder = await Windows.Graphics.Imaging.BitmapDecoder.CreateAsync(stream);
            var transform = new Windows.Graphics.Imaging.BitmapTransform { ScaledWidth = SonusValues.Tint.Sample, ScaledHeight = SonusValues.Tint.Sample };
            var data = await decoder.GetPixelDataAsync(Windows.Graphics.Imaging.BitmapPixelFormat.Bgra8, Windows.Graphics.Imaging.BitmapAlphaMode.Ignore, transform,
                Windows.Graphics.Imaging.ExifOrientationMode.IgnoreExifOrientation, Windows.Graphics.Imaging.ColorManagementMode.DoNotColorManage);
            return CoverTint.From(data.DetachPixelData(), Brightness, SonusValues.Tint.MaxLuminance);
        }
        catch (Exception ex) when (ex is HttpRequestException or TaskCanceledException or System.Runtime.InteropServices.COMException or ArgumentException)
        {
            return null; // SVG covers (the demo server) and broken images: the neutral tint
        }
    }
}
