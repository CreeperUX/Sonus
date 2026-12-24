namespace Sonus.Core;

/// <summary>设置 › 外观 › 主题 (decision D3 of docs/experience/README.md). Stored as its number in settings.json; nothing stored:
/// the system's.</summary>
public enum ThemeChoice { System = 0, Dark = 1, Light = 2 }

/// <summary>Which of the two themes is on.</summary>
public static class Themes
{
    /// <summary>The person's choice, or Windows'. While Windows has a high contrast theme on, it is the dark one: the app has no
    /// colours made for that, and one set of its own is what goes with those WinUI takes from Windows then. The window has to ask
    /// XAML for dark as well, which otherwise goes on giving a light window the light colours.</summary>
    public static bool IsLight(ThemeChoice choice, bool systemIsLight, bool highContrast) =>
        !highContrast && choice switch { ThemeChoice.Light => true, ThemeChoice.Dark => false, _ => systemIsLight };
}

/// <summary>A solid colour, for working with colours outside the window (its own type is Windows.UI.Color).</summary>
public readonly record struct Rgb(byte R, byte G, byte B)
{
    /// <summary><paramref name="amount"/> of this mixed into <paramref name="other"/> (CSS color-mix); also what is seen of
    /// this at that opacity over the other.</summary>
    public Rgb Over(Rgb other, double amount) => new(
        (byte)Math.Round(R * amount + other.R * (1 - amount)), (byte)Math.Round(G * amount + other.G * (1 - amount)), (byte)Math.Round(B * amount + other.B * (1 - amount)));

    /// <summary>A darker shade: 0 the colour … 1 black.</summary>
    public Rgb Darker(double amount) => new((byte)(R * (1 - amount)), (byte)(G * (1 - amount)), (byte)(B * (1 - amount)));

    /// <summary>The contrast with <paramref name="other"/>, 1 to 21 (WCAG 2): text needs 4.5, large text and icons 3.</summary>
    public double Contrast(Rgb other)
    {
        double a = Luminance, b = other.Luminance;
        return (Math.Max(a, b) + 0.05) / (Math.Min(a, b) + 0.05);
    }

    private double Luminance => 0.2126 * Linear(R) + 0.7152 * Linear(G) + 0.0722 * Linear(B);
    private static double Linear(byte channel) => channel / 255.0 is var v && v <= 0.04045 ? v / 12.92 : Math.Pow((v + 0.055) / 1.055, 2.4);
}

/// <summary>How bright a colour looks, of 255: how much red, green and blue count for it.</summary>
public readonly record struct Brightness(double Red, double Green, double Blue)
{
    public double Of(Rgb c) => Red * c.R + Green * c.G + Blue * c.B;
}

/// <summary>How a page takes its cover's colour (rule V2); the numbers are the shared ones (SonusValues.Tint).</summary>
public static class CoverTint
{
    /// <summary>The average of a small copy of the cover (BGRA pixels), darkened where it is brighter than
    /// <paramref name="most"/>, so that light text is readable on it.</summary>
    public static Rgb From(ReadOnlySpan<byte> bgra, Brightness brightness, double most)
    {
        long r = 0, g = 0, b = 0;
        int n = bgra.Length / 4;
        if (n == 0) return default;
        for (int i = 0; i + 3 < bgra.Length; i += 4) { b += bgra[i]; g += bgra[i + 1]; r += bgra[i + 2]; }
        var c = new Rgb((byte)(r / n), (byte)(g / n), (byte)(b / n));
        double bright = brightness.Of(c);
        return bright > most ? c.Darker(1 - most / bright) : c;
    }

    /// <summary>The same for the light theme: a colour darker than <paramref name="least"/> is mixed with white up to it. A
    /// page is then never darker than the window, and the colours named OnWindow can be read on it.</summary>
    public static Rgb Lightened(Rgb cover, Brightness brightness, double least)
    {
        double bright = brightness.Of(cover);
        return bright < least ? new Rgb(255, 255, 255).Over(cover, (least - bright) / (255 - bright)) : cover;
    }

    /// <summary>The page's colours: at its top, the cover's mixed into the panel's; in the middle, a deeper shade of it. Below
    /// that it goes over into the panel's own.</summary>
    public static (Rgb Top, Rgb Middle) Stops(Rgb cover, Rgb panel, double topMix, double middleShade, double middleMix) =>
        (cover.Over(panel, topMix), cover.Darker(middleShade).Over(panel, middleMix));
}
