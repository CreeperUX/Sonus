package com.creeperux.sonus.playback

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.creeperux.sonus.core.Album
import com.creeperux.sonus.core.PlayContext
import com.creeperux.sonus.core.PlaybackOrder
import com.google.common.collect.Range
import com.google.common.truth.Truth.assertThat
import com.google.common.truth.Truth.assertWithMessage
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject
import org.junit.Test
import org.junit.runner.RunWith
import kotlin.math.abs
import kotlin.random.Random

/** What is pressed while the connection to the session is slow, dead or gone, and what becomes of it (docs/protocol/connect.md,
 *  "What each device does with a session"), against the demo server. */
@RunWith(AndroidJUnit4::class)
class LostConnectionTest {
    private fun PlayerDesk.said() = toasts.map { it.text }

    /** [graceSeconds]: how long the session waits for a device that lost its connection. */
    private fun desk(graceSeconds: Int = 600, test: (PlayerDesk) -> Unit) =
        PlayerDesk(graceMs = graceSeconds * 1000 / PlayerDesk.SPEED.toInt()).use(test)

    /** The album plays here. */
    private fun playing(d: PlayerDesk) {
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(5)
        d.toasts.clear()
    }

    private fun another(d: PlayerDesk): Album = d.music.lib.albums.first { it.id != d.album.id && it.trackIds.size >= 3 && it.id != d.broken.first.id }

    private fun PlayerDesk.askedFor(what: String) = saidToSession.count { it == what }

    private fun place(seconds: Int) = buildJsonObject { put("positionMs", seconds * 1_000) }

    /** The session and this device's player agree: the same song, at the same place, and it plays here or is paused. [far]: what
     *  one says takes so many seconds to the other. */
    private fun agree(d: PlayerDesk, plays: Boolean, far: Double = 0.0) {
        val s = d.session
        assertWithMessage(d.describe()).that(s.playing).isEqualTo(plays)
        assertWithMessage(d.describe()).that(d.sounds).isEqualTo(plays)
        assertWithMessage(d.describe()).that(d.status).isEqualTo(if (plays) PlayerStatus.Playing else PlayerStatus.Paused)
        assertWithMessage(d.describe()).that(d.song).isEqualTo(s.current?.trackId)
        if (plays) assertWithMessage(d.describe()).that(s.activeDevice).isEqualTo("test-player-01")
        val there = d.link!!.session.positionAt(d.link!!.serverNow) / 1000.0
        assertWithMessage("${d.describe()}, the session at $there").that(there).isWithin(3.0 + 2 * far).of(d.position)
    }

    // ---------------------------------------------------------------- slow, or dead

    @Test
    fun aSlowConnectionIsNotADeadOne() = desk { d ->
        playing(d)
        d.farAway(4.0) // an answer takes eight seconds
        val connection = d.link!!.client.view.value.welcome
        d.playback.queueAdd(listOf(d.album.trackIds[2]))
        d.until("queued") { d.playback.queueEntries.any { it.manual } }
        d.playback.pause()
        d.run(1)
        assertThat(d.sounds).isFalse() // at once
        d.until("paused, for the session too") { !d.session.playing }
        d.playback.resume()
        d.until("it plays", within = 5) { d.sounds } // before the answer
        d.run(30)
        agree(d, plays = true, far = 4.0)
        assertThat(d.link!!.client.view.value.welcome).isEqualTo(connection)
        assertThat(d.said()).containsExactly("已加入播放队列")
    }

    @Test
    fun playOnADeadConnectionPlaysSoon() = desk { d ->
        playing(d)
        d.playback.pause()
        d.run(3)
        d.deadLine()
        d.playback.resume()
        d.until("it plays", within = 5) { d.sounds }
        val sound = d.sound()
        d.until("the session knows") { d.session.playing }
        d.run(5)
        assertThat(sound).isEmpty()
        agree(d, plays = true)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun aListOfThousandsGetsThereOnASlowNetwork() = desk { d ->
        val songs = d.album.trackIds
        d.playback.play(PlayContext("search", "x", "X"), List(9_000) { songs[it % songs.size] }, songs[0], startIndex = 0)
        d.playback.queueAdd(List(1_000) { songs[it % songs.size] })
        d.untilPlaying(songs[0])
        d.until("queued") { d.playback.queueEntries.count { it.manual } == 1_000 }
        d.run(5)
        d.toasts.clear()
        d.thinLine(14_000) // the queue in its new order (some 90 KB) comes before the answer, and takes six seconds
        d.playback.setOrder(PlaybackOrder.ShuffleTracks)
        d.until("in its new order") { d.link!!.isConnected && d.link!!.session.mode == "shuffleTracks" }
        d.run(30)
        assertThat(d.said()).isEmpty()
        assertThat(d.askedFor("mode")).isEqualTo(1)
        assertThat(d.sounds).isTrue()
    }

    // ---------------------------------------------------------------- a command without an answer

    @Test
    fun whatGotNoAnswerIsSentOnceMore() = desk { d ->
        val (a, b, c) = d.album.trackIds
        playing(d)
        d.deadLine()
        d.playback.queueAdd(listOf(c))
        d.playback.next()
        assertThat(d.song).isEqualTo(a)
        d.until("the next song", within = 30) { d.song == c && d.sounds }
        d.run(5)
        agree(d, plays = true)
        assertThat(d.askedFor("add")).isEqualTo(1)
        assertThat(d.askedFor("next")).isEqualTo(1)
        assertThat(d.said()).containsExactly("已加入播放队列")
        // an album, with the session nobody's
        d.other()
        assertThat(d.ask("transfer", buildJsonObject { put("to", "test-desk-0001"); put("play", false) }).ok).isTrue()
        d.wait { d.other().stop() }
        d.until("nobody's") { d.link!!.session.activeDevice == null }
        d.toasts.clear()
        d.deadLine()
        d.playAlbum(d.album, at = 1)
        d.until("the album", within = 30) { d.song == b && d.sounds }
        d.run(5)
        agree(d, plays = true)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun whatWasDoneIsNotDoneTwice() = desk { d ->
        val b = d.album.trackIds[1]
        playing(d)
        d.deadLine(heardThere = true) // only the answers are lost
        d.playback.next()
        d.until("the next song", within = 30) { d.song == b && d.sounds }
        d.run(20)
        agree(d, plays = true)
        assertThat(d.song).isEqualTo(b)
        assertThat(d.askedFor("next")).isEqualTo(1)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun nobodysLaterPressIsUndone() = desk { d ->
        val c = d.album.trackIds[2]
        d.other()
        playing(d)
        d.deadLine()
        d.playAlbum(another(d))
        d.run(4)
        val asked = buildJsonObject {
            putJsonObject("context") { put("kind", "album"); put("id", d.album.id); put("label", "X") }
            putJsonArray("ids") { d.album.trackIds.forEach { add(JsonPrimitive(it)) } }
            put("startId", c)
        }
        assertThat(d.ask("playContext", asked).ok).isTrue()
        d.until("what the other device asked for") { d.song == c && d.sounds }
        d.run(10)
        agree(d, plays = true)
        assertThat(d.song).isEqualTo(c)
        assertThat(d.said()).containsExactly("服务器没有回应。")
    }

    @Test
    fun aPauseAfterTheNextSongHoldsThatOne() = desk { d ->
        val b = d.album.trackIds[1]
        for (between in listOf(0.0, 2.0, 5.0, 11.0)) {
            playing(d)
            d.deadLine()
            d.playback.next()
            d.run(between)
            d.playback.pause()
            assertThat(d.sounds).isFalse()
            val sound = d.sound()
            d.until("the next song", within = 30) { d.song == b }
            d.run(10)
            assertWithMessage("$between s").that(sound).doesNotContain(true)
            agree(d, plays = false)
            assertWithMessage("$between s").that(d.said()).isEmpty()
        }
    }

    @Test
    fun theSongAskedForIsHeardThoughTheSessionStoppedMeanwhile() = desk(graceSeconds = 1) { d ->
        val b = d.album.trackIds[1]
        for (away in listOf(2, 8)) {
            playing(d)
            d.deadLine(heardThere = true)
            d.playback.next()
            d.until("done there") { d.session.current?.trackId == b }
            d.refuseConnect(away)
            d.until("the session stopped") { !d.session.playing }
            d.connected()
            d.until("the next song", within = 10) { d.song == b && d.sounds }
            d.run(10)
            agree(d, plays = true)
            // (after three seconds it is said that it could not be done)
            assertWithMessage("$away s").that(d.said()).isEqualTo(if (away > 3) listOf("正在重新连接服务器，稍后再试。") else emptyList<String>())
        }
    }

    @Test
    fun aSecondLostAnswerIsLikeALongLoss() = desk(graceSeconds = 10) { d ->
        val b = d.album.trackIds[1]
        playing(d)
        d.deadLine()
        d.nextLineOnlyWelcomes()
        d.playback.next()
        d.until("sent once more, and done", within = 30) { d.session.current?.trackId == b }
        d.refuseConnect(15)
        d.until("the session stopped") { !d.session.playing }
        assertThat(d.said()).containsExactly("服务器没有回应。")
        assertThat(d.song).isEqualTo(d.album.trackIds[0])
        assertThat(d.sounds).isTrue()
        d.connected()
        d.until("the next song", within = 10) { d.song == b && d.sounds }
        d.run(10)
        agree(d, plays = true)
        assertThat(d.askedFor("next")).isEqualTo(1)
    }

    @Test
    fun aSilentPhoneDoesNotBeginByItselfAWhileAfter() = desk(graceSeconds = 1) { d ->
        val b = d.album.trackIds[1]
        playing(d)
        d.playback.pause()
        d.run(3)
        d.deadLine(heardThere = true)
        d.playback.next()
        d.until("done there") { d.session.current?.trackId == b }
        d.refuseConnect(8)
        d.until("the session stopped") { !d.session.playing }
        d.connected()
        d.run(10)
        assertThat(d.sounds).isFalse()
        assertThat(d.song).isEqualTo(b)
        assertThat(d.session.playing).isFalse()
        assertThat(d.said()).containsExactly("正在重新连接服务器，稍后再试。")
    }

    @Test
    fun aSongThatWasNotGoneToUndoesNoPauseMadeElsewhere() = desk(graceSeconds = 1) { d ->
        d.other()
        playing(d)
        d.deadLine()
        d.playback.next()
        d.run(9)
        d.refuseConnect(8) // longer than a command waits
        d.until("said") { d.toasts.isNotEmpty() }
        assertThat(d.said()).containsExactly("正在重新连接服务器，稍后再试。")
        assertThat(d.sounds).isTrue()
        assertThat(d.ask("pause").ok).isTrue()
        d.connected()
        d.until("paused, as the other device asked") { !d.sounds }
        d.run(10)
        assertThat(d.song).isEqualTo(d.album.trackIds[0])
        agree(d, plays = false)
        assertThat(d.askedFor("next")).isEqualTo(0)
    }

    @Test
    fun aSongPickedAfterAPauseIsHeard() = desk { d ->
        val b = d.album.trackIds[1]
        for (heardThere in listOf(false, true)) {
            playing(d)
            d.deadLine(heardThere = heardThere)
            d.playback.sessionPlayer.pause() // (as from a headset)
            d.run(1)
            assertThat(d.sounds).isFalse()
            d.playback.sessionPlayer.seekToNext()
            d.until("the next song", within = 30) { d.song == b && d.sounds }
            val sound = d.sound()
            d.run(10)
            assertWithMessage("heard there $heardThere").that(sound).isEmpty()
            agree(d, plays = true)
            assertWithMessage("heard there $heardThere").that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPlaceAskedForWhileAnotherSongWaitsIsNotOneInThat() = desk { d ->
        val other = another(d)
        playing(d)
        d.cutConnect()
        d.playback.seek(30.0)
        d.farAway(1.0)
        d.connectAgain()
        d.playAlbum(other) // (it is still being told where the player is)
        d.playback.seek(90.0)
        d.until("the album") { d.song == other.trackIds[0] && d.sounds }
        d.run(10)
        assertThat(d.position).isLessThan(25.0)
        agree(d, plays = true, far = 1.0)
        assertThat(d.said()).isEmpty()
    }

    // ---------------------------------------------------------------- play, pause and a place during a loss

    @Test
    fun aPlaceAloneIsToldAndTheRestIsAsTheSessionSays() {
        for (grace in listOf(600, 5)) desk(graceSeconds = grace) { d -> // (the session still waits for this device, or not any more)
            d.other()
            playing(d)
            d.cutConnect()
            d.playback.seek(80.0)
            d.run(1)
            assertThat(d.ask("pause").ok).isTrue()
            d.run(10)
            assertThat(d.sounds).isTrue() // nobody can tell it
            d.connectAgain()
            d.until("paused, as the other device asked") { !d.sounds }
            d.run(5)
            agree(d, plays = false)
            assertWithMessage("$grace").that(d.session.positionMs / 1000.0).isIn(Range.closed(80.0, 100.0))
        }
    }

    @Test
    fun aPauseDuringALossStandsThoughSomebodyPlayed() = desk { d ->
        d.other()
        playing(d)
        d.cutConnect()
        d.playback.pause()
        d.run(2)
        assertThat(d.ask("pause").ok).isTrue()
        d.run(2)
        assertThat(d.ask("play").ok).isTrue()
        val sound = d.sound()
        val at = d.position
        d.connectAgain()
        d.until("the session is paused, too") { !d.session.playing }
        d.run(10)
        assertThat(sound).isEmpty()
        agree(d, plays = false)
        assertThat(d.position).isWithin(1.0).of(at)
        // and what is asked for later is done
        assertThat(d.ask("play").ok).isTrue()
        d.until("it plays") { d.sounds }
    }

    @Test
    fun playDuringALossStandsThoughSomebodyPaused() = desk { d ->
        d.other()
        playing(d)
        d.playback.pause()
        d.run(3)
        d.cutConnect()
        d.playback.resume()
        d.until("it plays") { d.sounds }
        d.run(5)
        assertThat(d.ask("play").ok).isTrue()
        assertThat(d.ask("pause").ok).isTrue()
        val sound = d.sound()
        d.connectAgain()
        d.until("the session plays, too") { d.session.playing }
        d.run(10)
        assertThat(sound).isEmpty()
        agree(d, plays = true)
        // and what is asked for later is done
        assertThat(d.ask("pause").ok).isTrue()
        d.until("it is paused") { !d.sounds }
    }

    @Test
    fun aPauseTakenBackDuringALossGoesOnThoughTheSessionStopped() = desk(graceSeconds = 5) { d ->
        playing(d)
        d.deadLine(heardThere = true)
        d.playback.pause()
        d.run(4)
        assertThat(d.session.playing).isFalse()
        d.deadLine() // the play goes nowhere
        d.playback.resume()
        d.until("it plays", within = 5) { d.sounds }
        d.run(1)
        val sound = d.sound()
        d.refuseConnect(9)
        d.until("nobody's") { d.session.activeDevice == null }
        d.connected()
        d.until("the session plays, too") { d.session.playing }
        d.run(10)
        assertThat(sound).isEmpty()
        agree(d, plays = true)
        assertThat(d.said()).isEmpty()
    }

    // ---------------------------------------------------------------- the line

    @Test
    fun aPauseDoesNotOvertakeTheAlbumBeforeIt() = desk { d ->
        val other = another(d)
        for (far in listOf(0.0, 1.0)) { // (the second time it is still told what was done here when they are pressed)
            playing(d)
            d.cutConnect()
            d.playback.seek(60.0)
            d.farAway(far)
            if (far > 0) d.connectAgain()
            d.playAlbum(other)
            d.playback.pause()
            val sound = d.sound()
            if (far == 0.0) d.connectAgain()
            d.until("the album") { d.song == other.trackIds[0] }
            d.run(10)
            assertWithMessage("$far").that(sound).doesNotContain(true)
            agree(d, plays = false)
            d.farAway(0.0)
            assertWithMessage("$far").that(d.said()).isEmpty()
        }
    }

    @Test
    fun whenAnotherDevicePlaysByThenOnlyAPickedSongStillGoes() = desk(graceSeconds = 5) { d ->
        val (a) = d.album.trackIds
        d.other()
        playing(d)
        d.cutConnect()
        d.until("nobody's") { d.session.activeDevice == null }
        assertThat(d.ask("play").ok).isTrue()
        d.playback.next()
        d.playback.previous()
        d.playback.pause()
        d.connectAgain()
        d.run(10)
        assertThat(d.sounds).isFalse()
        assertThat(d.session.activeDevice).isEqualTo("test-desk-0001")
        assertThat(d.session.playing).isTrue()
        assertThat(d.session.current?.trackId).isEqualTo(a)
        assertThat(d.askedFor("next")).isEqualTo(0)
        assertThat(d.said()).isEmpty()
        // an album is for whatever plays
        val other = another(d)
        assertThat(d.ask("transfer", buildJsonObject { put("to", "test-player-01"); put("play", true) }).ok).isTrue()
        d.untilPlaying(a)
        d.cutConnect()
        d.until("nobody's") { d.session.activeDevice == null }
        assertThat(d.ask("play").ok).isTrue()
        d.playAlbum(other)
        d.connectAgain()
        d.until("the album, there") { d.session.current?.trackId == other.trackIds[0] }
        d.run(5)
        assertThat(d.sounds).isFalse()
        assertThat(d.session.activeDevice).isEqualTo("test-desk-0001")
        assertThat(d.session.playing).isTrue()
    }

    @Test
    fun playAndAtOnceAPlaceInTheSong() = desk { d ->
        for (nobodys in listOf(false, true)) for (far in listOf(0.0, 0.1, 0.5)) for (between in listOf(0.0, 0.25, 1.0)) {
            playing(d)
            d.playback.seek(60.0)
            d.playback.pause()
            d.run(3)
            if (nobodys) {
                d.other()
                assertThat(d.ask("transfer", buildJsonObject { put("to", "test-desk-0001"); put("play", false) }).ok).isTrue()
                d.wait { d.other().stop() }
                d.until("nobody's") { d.link!!.session.activeDevice == null }
                d.other().start()
            }
            d.slow("stream", 1_000 / PlayerDesk.SPEED.toInt())
            d.farAway(far)
            d.playback.resume()
            d.run(between)
            d.playback.seek(5.0)
            d.run(10)
            val case = "nobody's $nobodys, $far s away, $between s between"
            assertWithMessage("$case: ${d.describe()}").that(d.position).isIn(Range.closed(5.0, 18.0))
            agree(d, plays = true)
            d.slow("stream", 0)
            d.farAway(0.0)
        }
    }

    // ---------------------------------------------------------------- all of it

    /** Anything pressed here, however the connection is meanwhile. SONUS_TEST_SEEDS, SONUS_TEST_SEED: how many, from which. */
    @Test
    fun whateverIsPressedHereLastStands() {
        val from = System.getenv("SONUS_TEST_SEED")?.toIntOrNull() ?: 1
        val seeds = System.getenv("SONUS_TEST_SEEDS")?.toIntOrNull() ?: 8
        val wrong = mutableListOf<String>()
        for (seed in from until from + seeds) desk(graceSeconds = 10) { d ->
            val r = Random(seed)
            fun <T> one(vararg of: T): T = of[r.nextInt(of.size)]
            d.other()
            val other = another(d)
            playing(d)
            d.playback.setOrder(PlaybackOrder.RepeatPlaylist)
            d.playback.seek(5.0)
            d.run(1)
            val far = one(0.0, 0.01, 0.02, 0.2, 0.7, 1.9)
            d.farAway(far)
            val did = mutableListOf("$far s away")
            var ends = setOf(true) // whether it may play at the end
            for (i in 1..7) {
                val what = one("pause", "play", "seek", "pause", "play", "drop", "back", "dead", "mute", "add", "next", "album")
                did += what
                when (what) {
                    "pause" -> { d.playback.pause(); ends = setOf(false) }
                    "play" -> { d.playback.resume(); ends = setOf(true) }
                    // (without an answer it may have been done or not; and in a session that is nobody's `next` plays nothing)
                    "next" -> { d.playback.next(); ends = ends + true }
                    "album" -> { d.playAlbum(other); ends = ends + true }
                    "seek" -> d.playback.seek(5.0 + r.nextInt(10))
                    "drop" -> d.refuseConnect(10_000)
                    "back" -> d.letIn()
                    "dead" -> d.deadLine()
                    "mute" -> d.deadLine(heardThere = true)
                    "add" -> d.ask("stopAfterCurrent", buildJsonObject { put("on", false) })
                }
                val wait = one(0.0, 0.05, 0.2, 0.6, 2.0, 4.0, 9.0)
                did += "$wait"
                d.run(wait)
            }
            d.letIn()
            d.connected()
            d.until("everything is answered") { !d.link!!.isAsking && !d.playback.tells }
            d.run(35)
            d.connected()
            d.run(10)
            val at = "seed $seed: ${did.joinToString(" ")}; ${d.describe()}"
            println(at)
            runCatching {
                assertThat(ends).contains(d.session.playing)
                agree(d, plays = d.session.playing, far)
                assertThat(d.askedFor("next")).isAtMost(did.count { it == "next" })
            }.onFailure { wrong += "$at: ${it.message?.lines()?.joinToString(" ")}" }
        }
        assertWithMessage(wrong.joinToString("\n")).that(wrong).isEmpty()
    }
}
