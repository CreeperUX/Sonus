using System.Globalization;
using System.Text.Json;

namespace Sonus.Core.Tests;

/// <summary>Which theme is on, how a page takes its cover's colour, and that the shared colours (docs/experience/values.json)
/// can be read on one another where the Windows app puts them: 4.5 : 1 for text, 3 : 1 for large text and icons.</summary>
public class ColoursTests
{
    // ---------------------------------------------------------------- which theme
    [Theory]
    [InlineData(ThemeChoice.System, false, false)]
    [InlineData(ThemeChoice.System, true, true)]
    [InlineData(ThemeChoice.Dark, true, false)]
    [InlineData(ThemeChoice.Light, false, true)]
    [InlineData((ThemeChoice)7, true, true)] // (a settings file from a later version)
    public void TheThemeIsTheChosenOne_OrTheSystems(ThemeChoice choice, bool systemIsLight, bool light) =>
        Assert.Equal(light, Themes.IsLight(choice, systemIsLight, highContrast: false));

    [Theory]
    [InlineData(ThemeChoice.System)]
    [InlineData(ThemeChoice.Light)]
    public void InHighContrastItIsTheDarkOne(ThemeChoice choice) =>
        Assert.False(Themes.IsLight(choice, systemIsLight: true, highContrast: true));

    [Fact]
    public void WhoNeverChoseGetsTheSystems() => Assert.Equal(ThemeChoice.System, default);

    // ---------------------------------------------------------------- a page's tint (rule V2)
    private static byte[] Pixels(params Rgb[] colours) => [.. colours.SelectMany(c => new byte[] { c.B, c.G, c.R, 255 })];
    private static readonly Brightness Eye = new(0.2126, 0.7152, 0.0722);
    private static Rgb Cover(params Rgb[] colours) => CoverTint.From(Pixels(colours), Eye, 120);

    [Fact]
    public void ACoversColourIsItsAverage() => Assert.Equal(new Rgb(100, 50, 20), Cover(new(80, 40, 0), new(120, 60, 40)));

    [Fact]
    public void ABrightOneIsDarkenedTo120_KeepingItsHue()
    {
        Assert.Equal(new Rgb(120, 120, 120), Cover(new Rgb(255, 255, 255)));
        var c = Cover(new Rgb(200, 220, 100)); // 207.1
        Assert.InRange(Eye.Of(c), 118.5, 120);
        Assert.Equal(200.0 / 220, (double)c.R / c.G, 0.02);
    }

    [Fact]
    public void NoPixelsAreNoError() => Assert.Equal(default, CoverTint.From([], Eye, 120));

    [Theory]
    [InlineData(0, 0, 0)]
    [InlineData(58, 65, 72)]
    [InlineData(0, 0, 255)]
    [InlineData(90, 16, 16)]
    public void InTheLightThemeADarkOneIsMixedWithWhiteUpToTheLimit(byte r, byte g, byte b)
    {
        var c = CoverTint.Lightened(new(r, g, b), Eye, 120);
        Assert.InRange(Eye.Of(c), 119.5, 120.5);
        Assert.Equal(Math.Sign(r - g), Math.Sign(c.R - c.G)); // its hue stays
        Assert.Equal(Math.Sign(g - b), Math.Sign(c.G - c.B));
    }

    [Fact]
    public void AndABrighterOneStays() => Assert.Equal(new Rgb(0, 200, 0), CoverTint.Lightened(new(0, 200, 0), Eye, 120));

    [Fact]
    public void TheTintIsTheColourMixedIntoThePanel_ThenADeeperShade()
    {
        var (top, middle) = CoverTint.Stops(new(100, 100, 100), new(20, 20, 20), topMix: 0.5, middleShade: 0.5, middleMix: 0.25);
        Assert.Equal(new Rgb(60, 60, 60), top);
        Assert.Equal(new Rgb(28, 28, 28), middle); // a quarter of (50, 50, 50): 27.5
    }

    // ---------------------------------------------------------------- contrast
    [Fact]
    public void ContrastIsWcags()
    {
        Assert.Equal(21, new Rgb(0, 0, 0).Contrast(new(255, 255, 255)), 0.001);
        Assert.Equal(1, new Rgb(90, 30, 7).Contrast(new(90, 30, 7)), 0.001);
        Assert.Equal(4.54, new Rgb(0x76, 0x76, 0x76).Contrast(new(255, 255, 255)), 0.01);
    }

    private static readonly JsonElement Values = Read();
    private static readonly string[] Both = ["dark", "light"];
    private const double Text = 4.5, Icon = 3;

    // what is written or drawn → what it is on; "a+b": b over a
    private static readonly (string Seen, string On, double Least)[] Pairs =
    [
        // the panels, and the cards on them
        ("text", "panel", Text), ("muted", "panel", Text), ("quiet", "panel", Icon), ("accentText", "panel", Text), ("accentMark", "panel", Icon),
        ("text", "raised", Text), ("muted", "raised", Text), ("quiet", "raised", Icon), ("accentText", "raised", Text), ("accentMark", "raised", Icon),
        ("text", "raisedHi", Text), ("accentText", "raisedHi", Text), ("warn", "panel", Text), ("bad", "panel", Text), ("warn", "raised", Text),
        // rows under the pointer and selected
        ("text", "panel+hover", Text), ("muted", "panel+hover", Text), ("accentText", "panel+hover", Text), ("accentText", "panel+tileHover", Text), ("accentMark", "panel+tileHover", Icon),
        // the top bar and the playback bar
        ("text", "window", Text), ("mutedOnWindow", "window", Text), ("accentTextOnWindow", "window", Text), ("accentTextOnWindow", "window+hover", Text), ("mutedOnWindow", "raised", Text), ("mutedOnWindow", "raisedHi", Text), ("quietOnWindow", "window", Text), ("accentMark", "window", Icon), ("good", "window", Icon), ("bad", "window", Icon),
        ("mutedOnWindow", "window+hover", Text), ("text", "window+hover", Text),
        ("onPlay", "play", Icon), ("progress", "window", Icon), ("progressActive", "window", Icon),
        // the accent's plates, the chosen chip, toasts, menus and dialogs
        ("onAccent", "accent", Text), ("onAccent", "accentHi", Text), ("panel", "text", Text),
        ("text", "toast", Text), ("muted", "toast", Text), ("accentText", "toast", Text), ("bad", "toast", Icon), ("info", "toast", Icon), ("text", "toast+hover", Text), ("mutedOnWindow", "toast", Text),
    ];

    public static IEnumerable<object[]> PairsInBothThemes() => from theme in Both from p in Pairs select new object[] { theme, p.Seen, p.On, p.Least };

    [Theory, MemberData(nameof(PairsInBothThemes))]
    public void WhatIsWrittenCanBeRead(string theme, string seen, string on, double least)
    {
        double contrast = Solid(seen, theme).Contrast(On(on, theme));
        Assert.True(contrast >= least, FormattableString.Invariant($"{seen} on {on} ({theme}): {contrast:0.00}, not {least}"));
    }

    /// <summary>The covers' colours that leave the least contrast: black, the brightest there is (120) and the brightest of each
    /// pure colour; and the pages without a cover.</summary>
    private static IEnumerable<Rgb> Covers()
    {
        yield return Cover(new Rgb(0, 0, 0));
        foreach (byte r in new byte[] { 0, 255 }) foreach (byte g in new byte[] { 0, 255 }) foreach (byte b in new byte[] { 0, 255 }) yield return Cover(new Rgb(r, g, b));
        yield return Colour(Values.GetProperty("sonus").GetProperty("tint").GetProperty("neutral").GetProperty("color").GetString()!);
    }

    /// <summary>In the light theme a page is never darker than the window, so all of it can be read anywhere on it, on every
    /// plate there is: a tile or a row, plain, under the pointer, selected, and both.</summary>
    [Theory]
    [InlineData("text", Text)]
    [InlineData("mutedOnWindow", Text)]
    [InlineData("accentTextOnWindow", Text)] // the title, the number, the heart and the level bars of what plays
    [InlineData("quietOnWindow", Icon)]      // hearts not given
    public void OnALightPageOfEveryCover(string seen, double least)
    {
        foreach (string? plate in new[] { null, "hover", "tile", "tileHover" }) Readable("light", seen, 0, plate, least);
    }

    /// <summary>In the dark theme a bright cover's page is at its top too bright for secondary text (rule V2 gives no other
    /// limit): this is where the app has it, from so many px down.</summary>
    [Theory]
    [InlineData("text", 0, null, Text)]              // titles, the kind above them, the lyrics page's head
    [InlineData("text", 100, "tile", Text)]          // the quick tiles
    [InlineData("text", 100, "tileHover", Text)]
    [InlineData("accentTextOnWindow", 170, "tile", Text)]
    [InlineData("mutedOnWindow", 145, null, Text)]   // a header's line of facts (a genre's, without a cover, is the highest)
    [InlineData("mutedOnWindow", 250, "hover", Text)]
    [InlineData("accentTextOnWindow", 280, null, Text)] // a card's title below its cover
    public void OnADarkPageOfEveryCover(string seen, int from, string? plate, double least) => Readable("dark", seen, from, plate, least);

    private static void Readable(string theme, string seen, int from, string? plate, double least)
    {
        foreach (var cover in Covers())
            for (int y = from; y <= 420; y += 10)
            {
                var page = Page(cover, theme, y);
                if (plate is not null) page = Lay(plate, theme, page);
                double contrast = Solid(seen, theme).Contrast(page);
                Assert.True(contrast >= least, FormattableString.Invariant($"{seen} at {y} px on the page of {cover} ({theme}{(plate is null ? "" : $", {plate}")}): {contrast:0.00}, not {least}"));
            }
    }

    /// <summary>The lines that are not sung are text with this opacity: the web client's on the lyrics page, where the text is
    /// large and the tint at its strongest (on a page of one pure bright colour, dark, it is a hair under 3), and on the card
    /// in the panel.</summary>
    [Theory, InlineData("dark", 2.9), InlineData("light", Icon)]
    public void TheLinesThatAreNotSungCanBeReadToo(string theme, double least)
    {
        foreach (var cover in Covers()) Assert.True(Solid("text", theme).Over(Page(cover, theme, 0), 0.66).Contrast(Page(cover, theme, 0)) >= least, $"{cover}");
        Assert.True(Solid("text", theme).Over(Solid("raised", theme), 0.62).Contrast(Solid("raised", theme)) >= Text);
    }

    // ---------------------------------------------------------------- reading the values
    /// <summary>The page's colour so far down (px), as the gradient goes.</summary>
    private static Rgb Page(Rgb cover, string theme, int y)
    {
        var tint = Values.GetProperty("sonus").GetProperty("tint");
        double Of(string name) => tint.GetProperty(name) is var v && v.TryGetProperty(theme, out var themed) ? themed.GetDouble() : v.GetProperty("value").GetDouble();
        var panel = Solid("panel", theme);
        if (theme == "light") cover = CoverTint.Lightened(cover, Eye, Of("lightMinLuminance"));
        var (top, middle) = CoverTint.Stops(cover, panel, Of("topMix"), Of("middleShade"), Of("middleMix"));
        double at = Math.Min(1, y / Of("height")), half = Of("middle");
        return at < half ? middle.Over(top, at / half) : panel.Over(middle, (at - half) / (1 - half));
    }

    private static Rgb On(string on, string theme) => on.Split('+') is [var plain, var plate] ? Lay(plate, theme, Solid(plain, theme)) : Solid(on, theme);
    private static Rgb Lay(string plate, string theme, Rgb on) { var (c, opacity) = Named(plate, theme); return c.Over(on, opacity); }
    private static Rgb Solid(string name, string theme) => Named(name, theme) is (var c, 1) ? c : throw new InvalidOperationException($"{name} is not solid");

    private static (Rgb Colour, double Opacity) Named(string name, string theme)
    {
        var entry = new[] { "kit", "sonus" }.Select(part => Values.GetProperty(part).GetProperty("color")).Where(c => c.TryGetProperty(name, out _)).Select(c => c.GetProperty(name)).Single();
        if (entry.TryGetProperty("as", out var other)) return Named(other.GetString()!, theme);
        var v = entry.GetProperty(theme);
        return v.ValueKind == JsonValueKind.String ? (Colour(v.GetString()!), 1) : (Colour(v.GetProperty("color").GetString()!), v.GetProperty("opacity").GetDouble());
    }

    private static Rgb Colour(string hex)
    {
        int n = int.Parse(hex.AsSpan(1), NumberStyles.HexNumber, CultureInfo.InvariantCulture);
        return new((byte)(n >> 16), (byte)(n >> 8), (byte)n);
    }

    private static JsonElement Read()
    {
        string root = AppContext.BaseDirectory;
        while (!File.Exists(Path.Combine(root, "docs", "experience", "values.json"))) root = Path.GetDirectoryName(root) ?? throw new InvalidOperationException("docs/experience/values.json not found");
        return JsonDocument.Parse(File.ReadAllText(Path.Combine(root, "docs", "experience", "values.json"))).RootElement.Clone();
    }
}
