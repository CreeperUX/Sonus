using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace Sonus.Controls;

/// <summary>
/// The colours of the theme that is on, as brushes for everything that is built in code (<see cref="Ui.Brush"/>).
/// <para>There is one brush for each, for as long as the app runs, and a change of the theme gives these same brushes the
/// other theme's colours. So whatever is built already changes with it wherever it is (a page, a row out of view, a menu in
/// a popup, a hover colour kept in a control's resources): nothing has to be told, looked up or built again, and nothing can
/// be forgotten. What is written in XAML (App.xaml's styles, MainWindow.xaml, a song's row) takes the same colours from
/// Values.xaml with ThemeResource, which the framework changes at the same moment.</para>
/// Only what is worked out from a colour needs to hear of it (<see cref="Changed"/>): a page's tint (View), and in MainWindow
/// the window buttons and the brushes that follow a state (<see cref="Ui.OwnBrush"/>).
/// </summary>
public static class Brushes
{
    private static readonly Dictionary<string, Func<SonusPalette, Color>> Colours = new()
    {
        ["PanelBrush"] = p => p.Panel,
        ["RaisedBrush"] = p => p.Raised,
        ["RaisedHiBrush"] = p => p.RaisedHi,
        ["HoverBrush"] = p => p.Hover,
        ["SurfaceBrush"] = p => p.Tile,
        ["SurfaceHoverBrush"] = p => p.TileHover,
        // the tile of what plays: in the light theme its name, in the accent's text colour, is too pale on a tile over a
        // tinted page (3.5 : 1 over a black cover's), so it gets a card's plate there
        ["CurrentSurfaceBrush"] = p => IsLight ? p.Raised : p.Tile,
        ["CurrentSurfaceHoverBrush"] = p => IsLight ? p.RaisedHi : p.TileHover,
        ["LineBrush"] = p => p.Line,
        ["TextPrimaryBrush"] = p => p.Text,
        ["TextSecondaryBrush"] = p => p.Muted,
        ["TextTertiaryBrush"] = p => p.Quiet,
        // the same two on the window (the top bar and the playback bar) and on the pages, which are tinted: both are darker
        // than a panel in the light theme
        ["MutedOnWindowBrush"] = p => p.MutedOnWindow,
        ["QuietOnWindowBrush"] = p => p.QuietOnWindow,
        ["AccentBrush"] = p => p.Accent,
        ["AccentHiBrush"] = p => p.AccentHi,
        ["AccentTextBrush"] = p => p.AccentText,
        ["AccentMarkBrush"] = p => p.AccentMark,
        ["OnAccentBrush"] = p => p.OnAccent,
        ["PlayBrush"] = p => p.Play,
        ["OnPlayBrush"] = p => p.OnPlay,
        ["ProgressBrush"] = p => p.Progress,
        ["ProgressActiveBrush"] = p => p.ProgressActive,
        ["GoodBrush"] = p => p.Good,
        ["WarnBrush"] = p => p.Warn,
        ["BadBrush"] = p => p.Bad,
        ["InfoBrush"] = p => p.Info,
        ["OfflineBrush"] = p => p.Bad with { A = 0x38 },      // the connection's pill without one: 22 %
        ["OfflineHoverBrush"] = p => p.Bad with { A = 0x4D }, // … 30 % under the pointer
        ["ToastBrush"] = p => p.Toast,                        // and what else floats: menus, dialogs, tooltips
        // over the window behind a dialog: the kit's --cx-scrim (docs/experience/values.json does not have it)
        ["ScrimBrush"] = _ => IsLight ? Color.FromArgb(0x47, 0x28, 0x24, 0x1E) : Color.FromArgb(0x8C, 0x03, 0x05, 0x06),
    };

    /// <summary>What WinUI's own controls are drawn with, by its names, where that is not to be its own grey.</summary>
    private static readonly Dictionary<string, string> Controls = new()
    {
        // buttons in the accent (sign in, install) and the pages' play button
        ["AccentButtonBackground"] = "AccentBrush", ["AccentButtonBackgroundPointerOver"] = "AccentHiBrush", ["AccentButtonBackgroundPressed"] = "AccentBrush",
        ["AccentButtonForeground"] = "OnAccentBrush", ["AccentButtonForegroundPointerOver"] = "OnAccentBrush", ["AccentButtonForegroundPressed"] = "OnAccentBrush",
        // under the pointer (WinUI's own is a white one, which would not show on a light panel); a button with a plate of its
        // own says otherwise
        ["ButtonBackgroundPointerOver"] = "HoverBrush", ["ButtonBackgroundPressed"] = "HoverBrush",
        ["ToggleButtonBackgroundPointerOver"] = "HoverBrush", ["ToggleButtonBackgroundPressed"] = "HoverBrush",
        // what floats over the window: solid (acrylic would also not show in the tests' pictures)
        ["MenuFlyoutPresenterBackground"] = "ToastBrush", ["MenuFlyoutPresenterBorderBrush"] = "LineBrush",
        ["FlyoutPresenterBackground"] = "ToastBrush", ["FlyoutBorderThemeBrush"] = "LineBrush", ["ContentDialogSmokeFill"] = "ScrimBrush",
        ["ComboBoxDropDownBackground"] = "ToastBrush", ["ComboBoxDropDownBorderBrush"] = "LineBrush",
        ["ToolTipBackgroundBrush"] = "ToastBrush", ["ToolTipForegroundBrush"] = "TextPrimaryBrush", ["ToolTipBorderBrush"] = "LineBrush",
        // lists: selection is shown by the playing song, not by the system's highlight
        ["ListViewItemBackgroundPointerOver"] = "HoverBrush", ["ListViewItemBackgroundPressed"] = "HoverBrush",
        ["ListViewItemBackgroundSelected"] = "SurfaceBrush", ["ListViewItemBackgroundSelectedPointerOver"] = "SurfaceHoverBrush", ["ListViewItemBackgroundSelectedPressed"] = "SurfaceHoverBrush",
    };

    private static readonly Dictionary<string, SolidColorBrush> All = Colours.Keys.ToDictionary(key => key, _ => new SolidColorBrush());

    /// <summary>The colours of the theme that is on.</summary>
    public static SonusPalette Palette { get; private set; } = SonusValues.Dark;
    public static bool IsLight { get; private set; }

    /// <summary>The other theme is on now; the brushes have its colours already.</summary>
    public static event Action? Changed;

    /// <summary>The brush of that name, always the same one.</summary>
    public static SolidColorBrush Of(string name) => All[name];

    /// <summary>Before the first window: puts the brushes WinUI's controls take, and its accent, into the app's resources.</summary>
    public static void AddTo(ResourceDictionary resources)
    {
        Colour();
        foreach (var (key, name) in Controls) resources[key] = All[name];
        // WinUI fills what is on (radio, toggle, slider) with Light2 in the dark theme and Dark1 in the light one, and writes
        // links in Light3, or Dark2 and Dark3 under the pointer: the accent as each theme can show it, not lighter and darker
        // tints of it. The accent itself is only the plate behind selected text, which is white in both.
        resources["SystemAccentColor"] = SonusValues.Light.AccentMark;
        resources["SystemAccentColorLight1"] = SonusValues.Dark.AccentHi;
        resources["SystemAccentColorLight2"] = SonusValues.Dark.AccentMark;
        resources["SystemAccentColorLight3"] = SonusValues.Dark.AccentText;
        resources["SystemAccentColorDark1"] = SonusValues.Light.AccentMark;
        resources["SystemAccentColorDark2"] = SonusValues.Light.AccentText;
        resources["SystemAccentColorDark3"] = SonusValues.Light.AccentText;
    }

    /// <summary>Turns the light theme on, or the dark one. (UI thread)</summary>
    public static void Show(bool light)
    {
        if (light == IsLight) return;
        IsLight = light;
        Palette = light ? SonusValues.Light : SonusValues.Dark;
        Colour();
        Changed?.Invoke();
    }

    private static void Colour() { foreach (var (name, colour) in Colours) All[name].Color = colour(Palette); }
}
