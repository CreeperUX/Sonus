namespace Sonus.Core.Audio;

/// <summary>
/// Helpers for managing <c>timeOffset</c> on <c>sonusQuality</c> streaming URLs and detecting whether the server
/// started the stream at <c>timeOffset</c> (live transcode) or at <c>0:00</c> (seekable rendition / original).
/// </summary>
public static class StreamUrlHelper
{
    /// <summary>
    /// Adds, updates, or removes the <c>timeOffset</c> query parameter in <paramref name="url"/> while preserving
    /// every other query parameter and any fragment unchanged.
    /// </summary>
    public static string WithTimeOffset(string url, int offsetSeconds)
    {
        if (string.IsNullOrEmpty(url)) return url;

        string fragment = "";
        int hashIdx = url.IndexOf('#');
        if (hashIdx >= 0)
        {
            fragment = url[hashIdx..];
            url = url[..hashIdx];
        }

        int qIdx = url.IndexOf('?');
        string baseUrl = qIdx >= 0 ? url[..qIdx] : url;
        string query = qIdx >= 0 ? url[(qIdx + 1)..] : "";

        var kept = new List<string>();
        if (!string.IsNullOrEmpty(query))
        {
            foreach (string part in query.Split('&', StringSplitOptions.RemoveEmptyEntries))
            {
                int eq = part.IndexOf('=');
                string key = eq >= 0 ? part[..eq] : part;
                if (key.Equals("timeOffset", StringComparison.OrdinalIgnoreCase))
                    continue;
                kept.Add(part);
            }
        }

        if (offsetSeconds > 0)
            kept.Add($"timeOffset={offsetSeconds}");

        return kept.Count > 0
            ? $"{baseUrl}?{string.Join('&', kept)}{fragment}"
            : $"{baseUrl}{fragment}";
    }

    /// <summary>True when <paramref name="url"/> carries a <c>sonusQuality</c> query parameter.</summary>
    public static bool HasSonusQuality(string url)
    {
        if (string.IsNullOrEmpty(url)) return false;
        int qIdx = url.IndexOf('?');
        if (qIdx < 0) return false;
        int hashIdx = url.IndexOf('#', qIdx);
        string query = hashIdx >= 0 ? url[(qIdx + 1)..hashIdx] : url[(qIdx + 1)..];
        foreach (string part in query.Split('&', StringSplitOptions.RemoveEmptyEntries))
        {
            int eq = part.IndexOf('=');
            string key = eq >= 0 ? part[..eq] : part;
            if (key.Equals("sonusQuality", StringComparison.OrdinalIgnoreCase))
                return true;
        }
        return false;
    }

    /// <summary>
    /// Determines whether an HTTP response to a request carrying <c>timeOffset &gt; 0</c> actually begins at
    /// <paramref name="requestedOffsetSeconds"/> (<c>true</c>) or begins at <c>0:00</c> as a seekable rendition or
    /// original file (<c>false</c>, in which case the client must clear its offset and seek via HTTP Range).
    /// </summary>
    public static bool IsServerAppliedTimeOffset(StreamMetadata? metadata, int requestedOffsetSeconds)
    {
        if (requestedOffsetSeconds <= 0) return false;
        if (metadata is null) return true;
        if (string.Equals(metadata.Quality, "transcode", StringComparison.OrdinalIgnoreCase)) return true;
        return !metadata.AcceptsRanges;
    }
}
