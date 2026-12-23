namespace Sonus.Core.Audio;

/// <summary>
/// How many steps down the automatic quality is (rule S2 of docs/experience/README.md): one when a song had to wait 4.5 s for
/// data, at most one for one song however often it waits; one up again after two songs in a row that did not.
/// </summary>
public sealed class AutoQuality
{
    /// <summary>A wait this long counts.</summary>
    public const long WaitMs = 4500;

    private bool _waited; // this song had to
    private int _smooth;  // songs in a row that did not

    public int Lowered { get; private set; }

    /// <summary>The song has waited that long. True: the quality went a step down (not twice for a song, nor below the
    /// lowest).</summary>
    public bool Waited(bool metered)
    {
        if (_waited) return false;
        _waited = true;
        _smooth = 0;
        if (Lowered >= QualityPolicy.MaxAutoDowngradeSteps(metered)) return false;
        Lowered++;
        return true;
    }

    /// <summary>The song ended by itself. True: the quality went a step up.</summary>
    public bool Ended()
    {
        bool smooth = !_waited;
        _waited = false;
        if (!smooth || Lowered == 0 || ++_smooth < 2) return false;
        _smooth = 0;
        Lowered--;
        return true;
    }

    /// <summary>Another song begins (one that was skipped is no smooth one).</summary>
    public void Begin() => _waited = false;

    /// <summary>Another network or another setting: anew.</summary>
    public void Reset() => (Lowered, _smooth, _waited) = (0, 0, false);
}
