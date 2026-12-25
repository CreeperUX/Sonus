package com.creeperux.sonus.core

import kotlin.math.pow

/** Streaming quality preference for Wi-Fi or cellular/metered networks. */
enum class AudioQuality {
    /** Automatic: lossless on Wi-Fi, high (Opus 160) on cellular/metered; may temporarily step down on slow buffering. */
    Auto,
    /** Opus 96 kbps. */
    Normal,
    /** Opus 160 kbps. */
    High,
    /** Opus 256 kbps. */
    VeryHigh,
    /** Lossless FLAC at original sample rate and bit depth. */
    Lossless,
}

/** EBU R128 loudness normalization target level. */
enum class LoudnessLevel {
    /** Disabled (default): play at unmodified level. */
    Off,
    /** -18 LUFS target. */
    Quiet,
    /** -14 LUFS target (default when enabled). */
    Normal,
    /** -11 LUFS target. */
    Loud,
}

/** Whether loudness normalization preserves relative track dynamics across an album or levels each track independently. */
enum class LoudnessMode { Album, Track }

/** Server-measured EBU R128 integrated loudness (LUFS) and true peak (linear, 1.0 = 0 dBFS). */
data class LoudnessInfo(
    val trackLufs: Double?,
    val trackPeak: Double?,
    val albumLufs: Double?,
    val albumPeak: Double?,
)

/** One pre-generated playback rendition available on the server. */
data class RenditionInfo(
    val tier: String,
    val format: String,
    val sampleRate: Int,
    val bitDepth: Int,
    val channels: Int,
    val totalSamples: Long,
    val bitRate: Int,
    val fileSize: Long,
)

/** Rendition catalog and EBU R128 loudness metadata returned by `getSonusRenditions`. */
data class SongRenditions(
    val id: String,
    val sourceFormat: String,
    val sourceLossless: Boolean,
    val sourceSampleRate: Int,
    val sourceBitDepth: Int,
    val sourceBitRate: Int,
    val loudness: LoudnessInfo?,
    val renditions: List<RenditionInfo>,
)

/** X-Sonus-* HTTP response headers captured from a stream response. */
data class StreamHeaderInfo(
    val quality: String? = null,
    val format: String? = null,
    val sampleRate: Int? = null,
    val bitDepth: Int? = null,
    val bitRate: Int? = null,
)

/** Display info for the playback-bar quality badge. */
data class QualityBadgeInfo(val text: String, val isLossless: Boolean, val isHiRes: Boolean) {
    companion object {
        val Empty = QualityBadgeInfo("", isLossless = false, isHiRes = false)
    }
}

/** Resolved stream request parameters: optional `sonusQuality` tier and optional fallback transcode target. */
data class StreamRequest(val sonusQuality: String?, val transcodeTo: String?)

/**
 * How many steps the automatic quality is lowered (rule S2 of docs/experience/README.md): a song that waited 4.5 s for data
 * takes the next one a step down, once however often it waits; two songs in a row that did not take it a step up again.
 */
class AutoQuality {
    /** Steps down from where the automatic quality begins. */
    var lowered = 0
        private set
    private var smooth = 0
    private var waited = false // the song that is on did

    /** The song waited long. [most]: how many steps down there are (none when the quality was chosen). True: a step lower now. */
    fun waited(most: Int): Boolean {
        val first = !waited
        waited = true
        smooth = 0
        if (!first || lowered >= most) return false
        lowered++
        return true
    }

    /** The song came to its end by itself. True: a step higher again. */
    fun ended(): Boolean {
        val good = !waited
        waited = false
        if (!good || lowered == 0 || ++smooth < 2) return false
        lowered--
        smooth = 0
        return true
    }

    /** Another song is begun before this one's end: it was neither. */
    fun left() {
        waited = false
    }

    /** Another network, or another setting. */
    fun reset() {
        lowered = 0
        smooth = 0
        waited = false
    }

    companion object {
        const val LONG_WAIT_MS = 4_500L
    }
}

/**
 * Pure streaming-quality, auto-downgrade, EBU R128 loudness-gain, and playback-bar badge policy matching
 * the Windows and Web clients.
 */
object QualityPolicy {
    private val tierLadder = listOf("lossless", "veryHigh", "high", "normal")
    private val losslessFormats = setOf("flac", "wav", "alac", "aiff", "ape", "wv", "dsf", "dff")
    private val legacyTranscoded = setOf("dsf", "dff", "ape", "wv", "tta", "tak", "mpc", "wma")
    private val unplayableLossy = setOf("wma", "mpc")

    /** Maximum number of automatic quality downgrade steps allowed on slow buffering for the active network. */
    fun maxAutoDowngradeSteps(metered: Boolean): Int = if (metered) 1 else 3

    /**
     * Resolves both `sonusQuality` and fallback `format` for a track:
     * - Unplayable source formats with [alwaysOriginal] fall back to legacy `format=mp3` (omitting `sonusQuality=original`).
     * - Unplayable source formats with a rendition tier send BOTH `sonusQuality` and `format=mp3` so the server serves
     *   the ready rendition when available or transcodes on the fly while pending.
     */
    fun resolveStreamRequest(
        suffix: String,
        setting: AudioQuality,
        metered: Boolean,
        alwaysOriginal: Boolean,
        autoDowngradeSteps: Int,
        serverHasRenditions: Boolean,
    ): StreamRequest {
        val unplayable = suffix.trim().lowercase() in legacyTranscoded
        val transcode = if (unplayable) "mp3" else null
        val tier = resolveTier(setting, metered, alwaysOriginal, autoDowngradeSteps, serverHasRenditions)
        if (tier == "original" && unplayable) return StreamRequest(sonusQuality = null, transcodeTo = transcode)
        return StreamRequest(sonusQuality = tier, transcodeTo = transcode)
    }

    fun targetLufs(level: LoudnessLevel): Double? = when (level) {
        LoudnessLevel.Off -> null
        LoudnessLevel.Quiet -> -18.0
        LoudnessLevel.Normal -> -14.0
        LoudnessLevel.Loud -> -11.0
    }

    /**
     * Resolves the `sonusQuality` query parameter for `stream`, or null when the server does not advertise
     * `sonusRenditions`. Auto-downgrade only applies when the active network's preference is [AudioQuality.Auto].
     */
    fun resolveTier(
        setting: AudioQuality,
        metered: Boolean,
        alwaysOriginal: Boolean,
        autoDowngradeSteps: Int,
        serverHasRenditions: Boolean,
    ): String? {
        if (!serverHasRenditions) return null
        if (alwaysOriginal) return "original"
        return when (setting) {
            AudioQuality.Lossless -> "lossless"
            AudioQuality.VeryHigh -> "veryHigh"
            AudioQuality.High -> "high"
            AudioQuality.Normal -> "normal"
            AudioQuality.Auto -> {
                val base = if (metered) 2 else 0
                val idx = (base + autoDowngradeSteps.coerceAtLeast(0)).coerceIn(0, tierLadder.lastIndex)
                tierLadder[idx]
            }
        }
    }

    /**
     * Computes the linear amplitude multiplier for loudness normalization using server EBU R128 loudness (with
     * true-peak clipping protection), falling back to ReplayGain tags referenced to -18 LUFS.
     * Whenever no valid peak value is available, positive boost is capped at 1.0 (attenuation-only) to prevent clipping.
     */
    fun computeLoudnessGain(
        level: LoudnessLevel,
        mode: LoudnessMode,
        loudness: LoudnessInfo?,
        rgAlbum: Double?,
        rgTrack: Double?,
        allowBoost: Boolean = true,
        rgAlbumPeak: Double? = null,
        rgTrackPeak: Double? = null,
    ): Double {
        val target = targetLufs(level) ?: return 1.0

        if (loudness != null) {
            val measured = if (mode == LoudnessMode.Album) loudness.albumLufs ?: loudness.trackLufs else loudness.trackLufs ?: loudness.albumLufs
            val peak = if (mode == LoudnessMode.Album) loudness.albumPeak ?: loudness.trackPeak else loudness.trackPeak ?: loudness.albumPeak
            if (measured != null && measured.isFinite()) {
                var linear = 10.0.pow((target - measured) / 20.0)
                val hasPeak = peak != null && peak.isFinite() && peak > 0.0001
                if (hasPeak && linear * peak > 1.0) {
                    linear = 1.0 / peak
                }
                val maxGain = if (allowBoost && hasPeak) 4.0 else 1.0
                return linear.coerceIn(0.05, maxGain)
            }
        }

        val rg = if (mode == LoudnessMode.Album) rgAlbum ?: rgTrack else rgTrack ?: rgAlbum
        if (rg != null && rg.isFinite()) {
            val rgPeak = if (mode == LoudnessMode.Album) rgAlbumPeak ?: rgTrackPeak else rgTrackPeak ?: rgAlbumPeak
            val db = rg + (target - (-18.0))
            var linear = 10.0.pow(db / 20.0)
            val hasPeak = rgPeak != null && rgPeak.isFinite() && rgPeak > 0.0001
            if (hasPeak && linear * rgPeak > 1.0) {
                linear = 1.0 / rgPeak
            }
            val maxGain = if (allowBoost && hasPeak) 4.0 else 1.0
            return linear.coerceIn(0.05, maxGain)
        }

        return 1.0
    }

    fun formatSampleRate(hz: Int): String {
        if (hz <= 0) return ""
        return if (hz % 1000 == 0) {
            "${hz / 1000} kHz"
        } else {
            val khz = hz / 1000.0
            val text = "%.1f".format(java.util.Locale.US, khz).removeSuffix(".0")
            "$text kHz"
        }
    }

    fun formatBadge(
        stream: StreamHeaderInfo?,
        renditions: SongRenditions?,
        track: Track?,
        requestedTier: String?,
    ): QualityBadgeInfo {
        if (stream != null && (!stream.quality.isNullOrEmpty() || !stream.format.isNullOrEmpty())) {
            val fmt = stream.format.orEmpty().trim().lowercase()
            val q = stream.quality.orEmpty().trim()
            var sr = stream.sampleRate ?: 0
            var bd = stream.bitDepth ?: 0
            var br = stream.bitRate ?: 0
            if (q == "original" && track != null) {
                if (sr <= 0) sr = track.sampleRate
                if (bd <= 0) bd = track.bitDepth
                if (br <= 0) br = track.bitrate
            }
            return buildBadge(fmt, q, sr, bd, br)
        }

        if (!requestedTier.isNullOrEmpty() && requestedTier != "original" && renditions != null) {
            val srcFmt = renditions.sourceFormat.ifEmpty { track?.suffix.orEmpty() }.trim().lowercase()
            val isUnplayableLossy = srcFmt in unplayableLossy
            val lookupTier = if (isUnplayableLossy && (requestedTier.equals("lossless", true) || requestedTier.equals("veryHigh", true))) "high" else requestedTier
            val r = renditions.renditions.firstOrNull { it.tier.equals(lookupTier, ignoreCase = true) }
            if (r != null) return buildBadge(r.format.lowercase(), r.tier, r.sampleRate, r.bitDepth, r.bitRate)
            if (srcFmt in legacyTranscoded) {
                val kbps = when (lookupTier.lowercase()) {
                    "veryhigh" -> 256
                    "high" -> 160
                    "normal" -> 96
                    else -> 320
                }
                return buildBadge("mp3", "transcode", 48000, 0, kbps)
            }
            if (!renditions.sourceLossless && (lookupTier.equals("lossless", true) || lookupTier.equals("veryHigh", true)) && renditions.sourceFormat.isNotEmpty()) {
                return buildBadge(renditions.sourceFormat.lowercase(), "original", renditions.sourceSampleRate, renditions.sourceBitDepth, renditions.sourceBitRate)
            }
            val lookupKbps = when (lookupTier.lowercase()) {
                "veryhigh" -> 256
                "high" -> 160
                "normal" -> 96
                else -> 0
            }
            if (lookupKbps > 0 && (renditions.sourceLossless || renditions.sourceBitRate <= 0 || renditions.sourceBitRate > lookupKbps)) {
                return buildBadge("opus", "transcode", 48000, 0, lookupKbps)
            }
            if (!renditions.sourceLossless && renditions.sourceFormat.isNotEmpty()) {
                return buildBadge(renditions.sourceFormat.lowercase(), "original", renditions.sourceSampleRate, renditions.sourceBitDepth, renditions.sourceBitRate)
            }
        }

        if (track == null) return QualityBadgeInfo.Empty
        if (requestedTier == null && track.suffix in legacyTranscoded) {
            return QualityBadgeInfo("MP3 320", isLossless = false, isHiRes = false)
        }
        val fallbackFmt = track.suffix.ifEmpty { track.codec }.lowercase()
        return buildBadge(fallbackFmt, if (track.isLossless) "lossless" else "original", track.sampleRate, track.bitDepth, track.bitrate, track.codec)
    }

    private fun buildBadge(fmt: String, quality: String, sampleRate: Int, bitDepth: Int, bitRate: Int, codecHint: String? = null): QualityBadgeInfo {
        val lossless = quality == "lossless" || bitDepth > 0 || fmt in losslessFormats
        if (lossless) {
            val hiRes = bitDepth > 16 || sampleRate > 48_000
            val rate = formatSampleRate(sampleRate)
            val detail = when {
                rate.isNotEmpty() && bitDepth > 0 -> "$rate/$bitDepth 位"
                rate.isNotEmpty() -> rate
                bitDepth > 0 -> "$bitDepth 位"
                else -> ""
            }
            return QualityBadgeInfo(if (detail.isNotEmpty()) "无损 · $detail" else "无损", isLossless = true, isHiRes = hiRes)
        }

        if (fmt == "opus") {
            val kbps = if (bitRate > 0) bitRate else when (quality) {
                "veryHigh" -> 256
                "high" -> 160
                "normal" -> 96
                else -> 0
            }
            return QualityBadgeInfo(if (kbps > 0) "Opus $kbps" else "Opus", isLossless = false, isHiRes = false)
        }

        val codec = when (fmt) {
            "mp3" -> "MP3"
            "aac", "m4a" -> "AAC"
            "ogg", "oga", "vorbis" -> "Vorbis"
            else -> if (!codecHint.isNullOrBlank() && codecHint != "?") codecHint else fmt.uppercase()
        }
        if (codec.isEmpty()) return QualityBadgeInfo.Empty
        return QualityBadgeInfo(if (bitRate > 0) "$codec $bitRate" else codec, isLossless = false, isHiRes = false)
    }
}
