package com.creeperux.sonus.core

import com.google.common.truth.Truth.assertThat
import com.google.common.truth.Truth.assertWithMessage
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.double
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Test
import java.io.File
import kotlin.math.roundToLong

/**
 * The shared behaviour data (docs/experience/behaviour-vectors.json; how it works: behaviour-vectors.md beside it) run
 * against this app's own code. Every section is run here or said to be out of reach (what lives in the app's player has
 * no tests here), and what the app is known to do otherwise is listed by name.
 */
class BehaviourVectorsTest {
    /** What this app is known to do otherwise: "section/case" → why. A case that starts to pass must be taken off. */
    private val known = emptyMap<String, String>()

    /** Sections whose code these tests cannot get at: section → where it is. */
    private val notReached = mapOf("replayGain" to "LocalPlayback.applyVolume (android/app)")

    private val run = mapOf<String, (JsonElement) -> Unit>(
        "played" to { c -> assertThat(Scrobbling.enough(J.num(c, "heardMs").toLong(), J.num(c, "lengthMs").toLong())).isEqualTo(J.bool(c, "counts")) },
        "autoQuality" to ::autoQuality,
        "gain" to ::gain,
        "badge" to ::badge,
        "length" to { c -> assertThat(Formats.duration(J.num(c, "seconds"))).isEqualTo(J.str(c, "text")) },
        "longLength" to { c -> assertThat(Formats.longDuration(J.num(c, "seconds"))).isEqualTo(J.str(c, "text")) },
        "songs" to { c -> assertThat(Formats.songs(J.int(c, "count"))).isEqualTo(J.str(c, "text")) },
        "greeting" to { c -> assertThat(Formats.greeting(J.int(c, "hour"))).isEqualTo(J.str(c, "text")) },
        "hiRes" to { c -> assertThat(song("t", "al", J.str(c, "codec")!!, J.int(c, "bitDepth"), J.int(c, "sampleRate")).isHiRes).isEqualTo(J.bool(c, "hiRes")) },
        "longUnheard" to ::longUnheard,
        "lyrics" to { c -> sameLines(c, LyricsParser.parse(J.str(c, "text"))) },
        "structuredLyrics" to { c -> sameLines(c, LyricsParser.fromStructured(c.jsonObject.getValue("entry"))) },
        "currentLine" to { c ->
            val lines = J.array(c, "times").map { LyricLine(number(it), "") }
            assertThat(LyricsParser.currentLine(lines, J.num(c, "position"))).isEqualTo(J.int(c, "line"))
        },
    )

    private val sections: JsonObject = Json.parseToJsonElement(
        File(System.getProperty("sonus.repo") ?: "../..", "docs/experience/behaviour-vectors.json").readText(),
    ).jsonObject.getValue("sections").jsonObject

    @Test
    fun theAppDoesWhatTheDataSays() {
        val problems = mutableListOf<String>()
        var cases = 0
        for ((section, body) in sections) {
            val check = run[section] ?: continue
            for (c in J.array(body, "cases")) {
                val key = "$section/${J.str(c, "name")}"
                val wrong = try { check(c); null } catch (e: AssertionError) { e }
                cases++
                if (key in known) {
                    if (wrong == null) problems += "this passes now: take \"$key\" off the known differences"
                } else if (wrong != null) problems += "$key: ${wrong.message}"
            }
        }
        println("Behaviour vectors: $cases cases, ${known.size} known differences")
        assertWithMessage(problems.joinToString("\n")).that(problems).isEmpty()
    }

    @Test
    fun everySectionIsRunOrSaidToBeOutOfReach_andTheKnownDifferencesAreCasesOfIt() {
        assertThat(run.keys.toList() + notReached.keys).containsExactlyElementsIn(sections.keys)
        val all = sections.flatMap { (section, body) -> J.array(body, "cases").map { "$section/${J.str(it, "name")}" } }
        assertThat(all).containsAtLeastElementsIn(known.keys)
    }

    // ---------------------------------------------------------------- the sections that need more than a line

    private fun autoQuality(c: JsonElement) {
        val most = J.obj(sections["autoQuality"], "most")
        assertThat(QualityPolicy.maxAutoDowngradeSteps(metered = false)).isEqualTo(J.int(most, "wifi"))
        assertThat(QualityPolicy.maxAutoDowngradeSteps(metered = true)).isEqualTo(J.int(most, "mobile"))
        var mobile = J.str(c, "network") == "mobile"
        var original = J.bool(c, "original")
        val setting = mutableMapOf("wifi" to quality(J.str(c, "wifi")), "mobile" to quality(J.str(c, "mobile")))
        fun tier(lowered: Int) = QualityPolicy.resolveTier(setting.getValue(if (mobile) "mobile" else "wifi"), mobile, original, lowered, serverHasRenditions = true)
        assertThat(tier(0)).isEqualTo(J.str(c, "start"))
        val auto = AutoQuality()
        // (as LocalPlayback.mostSteps: none for a quality that was chosen)
        fun most() = if (original || setting.getValue(if (mobile) "mobile" else "wifi") != AudioQuality.Auto) 0 else QualityPolicy.maxAutoDowngradeSteps(mobile)
        for ((i, step) in J.array(c, "steps").withIndex()) {
            when (J.str(step, "do")) {
                "stall" -> if (J.num(step, "ms") >= AutoQuality.LONG_WAIT_MS) auto.waited(most())
                "end" -> auto.ended()
                "skip" -> auto.left()
                else -> auto.reset()
            }
            assertWithMessage("lowered after step ${i + 1}").that(auto.lowered).isEqualTo(J.int(step, "lowered"))
            when (val what = J.str(step, "do")) {
                "network" -> mobile = J.str(step, "to") == "mobile"
                "setting" -> setting[J.str(step, "of")!!] = quality(J.str(step, "to"))
                "original" -> original = J.bool(step, "on")
                "stall", "end", "skip" -> Unit
                else -> throw IllegalStateException("a step this test does not know: $what")
            }
            assertWithMessage("step ${i + 1}").that(tier(J.int(step, "lowered"))).isEqualTo(J.str(step, "tier"))
        }
    }

    private fun quality(name: String?) = AudioQuality.entries.first { it.name.equals(name, ignoreCase = true) }

    private fun gain(c: JsonElement) {
        val tags = J.obj(c, "tags")
        val gain = QualityPolicy.computeLoudnessGain(
            level = LoudnessLevel.entries.first { it.name.equals(J.str(c, "level"), ignoreCase = true) },
            mode = LoudnessMode.entries.first { it.name.equals(J.str(c, "by"), ignoreCase = true) },
            loudness = J.obj(c, "measured")?.let { LoudnessInfo(J.numOrNull(it, "trackLufs"), J.numOrNull(it, "trackPeak"), J.numOrNull(it, "albumLufs"), J.numOrNull(it, "albumPeak")) },
            rgAlbum = J.numOrNull(tags, "albumGain"),
            rgTrack = J.numOrNull(tags, "trackGain"),
            rgAlbumPeak = J.numOrNull(tags, "albumPeak"),
            rgTrackPeak = J.numOrNull(tags, "trackPeak"),
        )
        assertThat(gain).isWithin(0.001).of(J.num(c, "gain"))
    }

    private fun badge(c: JsonElement) {
        fun whole(name: String) = J.numOrNull(c, name)?.toInt()
        val sent = StreamHeaderInfo(J.str(c, "quality"), J.str(c, "format"), whole("sampleRate"), whole("bitDepth"), whole("bitRate"))
        assertThat(QualityPolicy.formatBadge(sent, null, null, null)).isEqualTo(QualityBadgeInfo(J.str(c, "text")!!, J.bool(c, "lossless"), J.bool(c, "hiRes")))
    }

    private fun longUnheard(c: JsonElement) {
        val tracks = mutableListOf<Track>()
        val albums = J.array(c, "albums").map { a ->
            val album = Album(id = J.str(a, "id")!!, title = "", artist = "", artistId = "ar")
            for (days in J.array(a, "songs")) {
                val t = song("${album.id}${album.trackIds.size}", album.id)
                t.lastPlayed = number(days)?.let { System.currentTimeMillis() - (it * 86_400_000).roundToLong() }
                tracks += t
                album.trackIds += t.id
            }
            album
        }
        assertThat(HomeShelves.from(LibrarySnapshot(tracks, albums, emptyList()), emptyList()).forgotten.map { it.id })
            .isEqualTo(J.array(c, "shown").map { it.jsonPrimitive.content })
    }

    private fun sameLines(c: JsonElement, lines: List<LyricLine>?) {
        fun rounded(time: Double?, text: String) = LyricLine(time?.let { (it * 1e6).roundToLong() / 1e6 }, text)
        assertThat(lines.orEmpty().map { rounded(it.time, it.text) }).isEqualTo(J.array(c, "lines").map { rounded(J.numOrNull(it, "time"), J.str(it, "text")!!) })
    }

    private fun song(id: String, album: String, codec: String = "FLAC", bitDepth: Int = 16, sampleRate: Int = 44100) =
        Track(id = id, title = id, artist = "", artistId = "ar", album = "", albumId = album, albumArtist = "", codec = codec, bitDepth = bitDepth, sampleRate = sampleRate)

    private fun number(v: JsonElement): Double? = if (v is JsonNull) null else (v as JsonPrimitive).double
}
