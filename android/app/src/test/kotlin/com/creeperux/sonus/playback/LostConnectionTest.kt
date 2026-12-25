package com.creeperux.sonus.playback

import android.os.SystemClock
import androidx.media3.common.Player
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

    /** One of [PAUSES]: whoever pauses, it is the same. The music is silent at once. */
    private fun pause(d: PlayerDesk, how: String) {
        when (how) {
            "pressed" -> d.playback.pause()
            "headphones" -> d.unplug()
            "another app" -> {
                d.takeSound()
                // (the player hears of it on its own thread, and may be silent already between two songs)
                d.until("$how: silent", within = 2) { !d.playback.exo.playWhenReady && !d.sounds }
            }
        }
        assertWithMessage("$how: ${d.describe()}").that(d.sounds).isFalse()
    }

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

    /** The two clocks have drifted apart since the server last said its own. */
    @Test
    fun whatWasDoneIsNotDoneTwiceByAnotherClock() {
        for (off in listOf(-10.0, -5.0, 5.0)) desk { d ->
            val b = d.album.trackIds[1]
            playing(d)
            d.farAway(2.0) // (when the test itself is held up, the app's clock stands still: the server is that much later, too)
            d.run(5)
            d.serverClockIsOff(off)
            d.deadLine(heardThere = true)
            d.playback.next()
            d.until("done there") { d.askedFor("next") == 1 }
            d.farAway(0.0)
            d.anotherLine()
            d.until("the next song, $off", within = 30) { d.song == b && d.sounds }
            d.run(10)
            agree(d, plays = true)
            assertWithMessage("$off").that(d.song).isEqualTo(b)
            assertWithMessage("$off").that(d.askedFor("next")).isEqualTo(1)
            assertWithMessage("$off").that(d.said()).isEmpty()
        }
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
        for (pause in PAUSES) for (between in listOf(0.0, 2.0, 5.0, 11.0)) {
            val how = "$pause after $between s"
            playing(d)
            d.deadLine()
            d.playback.next()
            d.run(between)
            pause(d, pause)
            val sound = d.sound()
            d.until("the next song", within = 30) { d.song == b }
            d.run(10)
            assertWithMessage(how).that(sound).doesNotContain(true)
            agree(d, plays = false)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPlayTakesBackThePauseThatWaitsBehindTheNextSong() {
        for (pause in listOf("pressed", "headphones")) for (between in listOf(0.0, 1.0)) desk { d ->
            val b = d.album.trackIds[1]
            playing(d)
            d.cutConnect()
            if (pause == "headphones") d.playback.pause() // (or it is the song before that they pause)
            d.playback.next()
            if (pause == "pressed") d.playback.pause() else d.unplug()
            d.playback.resume()
            d.run(between)
            d.connectAgain()
            val how = "$pause, $between s"
            d.until("the next song, $how", within = 30) { d.song == b && d.sounds }
            d.run(10)
            agree(d, plays = true)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun theSameSongOnceMoreIsNotTakenToThePlaceFromBeforeIt() {
        for (what in listOf("the same album", "previous")) for (after in listOf(false, true)) desk { d ->
            val how = "$what, a place after it: $after"
            playing(d)
            d.deadLine(heardThere = true) // (the server does it all, and nobody hears of it)
            d.playback.seek(8.0)
            d.run(0.3)
            if (what == "previous") d.playback.previous() else d.playAlbum()
            val asked = SystemClock.elapsedRealtime()
            if (after) d.playback.seek(60.0)
            d.until("the connection is given up, $how", within = 60) { !d.link!!.isConnected }
            d.connected()
            d.run(10)
            val since = (SystemClock.elapsedRealtime() - asked) / 1000.0
            val at = d.position - if (after) 60 else 0
            assertWithMessage("$how, $since s after: ${d.describe()}").that(at).isWithin(2.5).of(since)
            agree(d, plays = true)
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

    /** Play was pressed without a connection, and a pause comes at any moment from when that is back until the session has what
     *  was done here. [asleep]: the session is nobody's (this device had said goodbye), else this device's. */
    private fun pausedWhileItIsTold(asleep: Boolean, far: Double, steps: Int, step: Double) = desk { d ->
        for (i in 0..steps) for (pause in if (i == 2) PAUSES else PAUSES.take(2)) {
            val how = "$pause ${i * step} s after the connection, asleep $asleep"
            d.farAway(0.0)
            d.background(false)
            playing(d)
            d.playback.pause()
            if (asleep) {
                d.background(true)
                d.run(65)
                assertThat(d.link!!.isAwake).isFalse()
                assertThat(d.session.activeDevice).isNull()
                d.refuseConnect(3_600)
            } else {
                d.run(3)
                d.cutConnect()
            }
            d.playback.resume()
            d.until("it plays") { d.sounds }
            d.run(3)
            d.farAway(far)
            d.letIn()
            d.link!!.client.reconnectNow()
            d.until("connected") { d.link!!.isConnected }
            d.run(i * step)
            pause(d, pause)
            val sound = d.sound()
            val at = d.position
            d.run(8 + 6 * far)
            assertWithMessage("$how: ${d.describe()}").that(sound).doesNotContain(true)
            assertWithMessage("$how: ${d.describe()}").that(d.session.playing).isFalse()
            assertWithMessage("$how: ${d.describe()}").that(d.session.positionMs / 1000.0).isWithin(1.5 + 2 * far).of(at)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPauseWhileTheServerIsToldOfThePlayStands() {
        pausedWhileItIsTold(asleep = false, far = 0.5, steps = 4, step = 0.5)
        pausedWhileItIsTold(asleep = true, far = 0.5, steps = 6, step = 0.35)
    }

    @Test
    fun aPauseStandsThoughItsAnswerTakesLong() {
        pausedWhileItIsTold(asleep = false, far = 2.2, steps = 4, step = 1.8)
        pausedWhileItIsTold(asleep = true, far = 2.2, steps = 4, step = 1.6)
    }

    @Test
    fun aPauseHoldsTheSongThatWaitsForTheConnection() {
        for (pause in PAUSES) for (what in listOf("next", "album")) for (far in listOf(0.05, 0.4)) desk { d ->
            val how = "$pause, $what, $far s away"
            playing(d)
            d.farAway(far)
            d.cutConnect()
            d.run(3)
            val song = if (what == "next") d.album.trackIds[1] else another(d).trackIds[0]
            if (what == "next") d.playback.next() else d.playAlbum(another(d))
            d.run(0.7)
            pause(d, pause)
            val sound = d.sound()
            d.letIn()
            d.link!!.client.reconnectNow()
            d.until("$how: the song") { d.song == song }
            d.run(15)
            assertWithMessage(how).that(sound).doesNotContain(true)
            agree(d, plays = false, far)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPauseTakesBackThePlayThatWaits() {
        for (pause in PAUSES) for (i in 0..4) desk { d ->
            val how = "$pause, play ${i * 0.2} s after the connection"
            playing(d)
            d.cutConnect()
            d.playback.pause()
            d.run(3)
            d.farAway(0.4)
            d.letIn()
            d.link!!.client.reconnectNow()
            d.until("connected") { d.link!!.isConnected }
            d.run(i * 0.2)
            d.playback.resume() // (it plays at once, and waits until the server has been told of the pause)
            d.until("it plays", within = 5) { d.sounds }
            pause(d, pause)
            val sound = d.sound()
            d.run(20)
            assertWithMessage(how).that(sound).doesNotContain(true)
            agree(d, plays = false, far = 0.4)
        }
    }

    @Test
    fun headphonesPulledOutBeforeTheAnswerToPlayKeepItSilent() {
        for (after in listOf(0.3, 0.8, 1.3)) for (what in listOf("play", "album", "without a connection")) desk { d ->
            val how = "$what, $after s after"
            val other = another(d)
            playing(d)
            d.playback.pause()
            d.run(3)
            if (what != "without a connection") d.farAway(1.4) else {
                d.background(true)
                d.run(70)
                d.background(false) // (nobody's: it does not play before the server says so, or three seconds went by)
                d.until("connected") { d.link!!.isConnected }
                d.run(3)
                assertThat(d.link!!.session.activeDevice).isNull()
                d.cutConnect()
            }
            val sound = d.sound()
            if (what == "album") d.playAlbum(other) else d.playback.resume()
            d.run(after)
            assertWithMessage("$how: ${d.describe()}").that(d.sounds).isFalse()
            d.unplug()
            d.run(6)
            if (what == "without a connection") d.connectAgain()
            d.run(10)
            assertWithMessage("$how: ${d.describe()}").that(sound).doesNotContain(true)
            assertWithMessage("$how: ${d.describe()}").that(d.session.playing).isFalse()
            assertWithMessage(how).that(d.song).isEqualTo(if (what == "album") other.trackIds[0] else d.album.trackIds[0])
            d.farAway(0.0)
            playsWhenAsked(d, how)
        }
    }

    @Test
    fun whatStopsTheSoundHereDoesNotStopTheDeviceItWasGivenTo() {
        for (how in listOf("headphones", "another app")) for (far in listOf(0.05, 0.3, 1.0)) for (to in listOf("there", "gone", "back here")) desk { d ->
            d.other()
            playing(d)
            d.farAway(far)
            d.link!!.transfer(if (to == "gone") "test-gone-0001" else "test-desk-0001")
            if (to == "back here") d.link!!.transfer("test-player-01")
            assertWithMessage(d.describe()).that(d.sounds).isTrue()
            pause(d, how)
            d.run(10)
            val there = to == "there"
            val says = "$how, $far s away, $to: ${d.describe()}"
            assertWithMessage(says).that(d.sounds).isFalse()
            assertWithMessage(says).that(d.session.playing).isEqualTo(there)
            if (there) assertWithMessage(says).that(d.session.activeDevice).isEqualTo("test-desk-0001")
        }
    }

    @Test
    fun playWhileAwayIsForThisDeviceThoughAnotherOneHadItSince() {
        for (awake in listOf(false, true)) for (away in listOf(0, 6)) for (plays in listOf(false, true)) desk { d ->
            if (awake && away == 0) return@desk // (it is without one in any case)
            val how = "awake $awake, $away s without a connection, the other one plays $plays"
            playing(d)
            d.playback.pause()
            d.background(true)
            d.run(70)
            assertThat(d.link!!.isAwake).isFalse()
            d.background(false)
            d.until("connected") { d.link!!.isConnected }
            d.run(3)
            assertThat(d.link!!.session.activeDevice).isNull()
            if (awake) d.cutConnect() else {
                d.background(true)
                d.run(70)
                assertThat(d.link!!.isAwake).isFalse()
                if (away > 0) d.refuseConnect(3_600)
            }
            d.other()
            assertThat(d.ask("play").ok).isTrue()
            d.run(10)
            if (!plays) assertThat(d.ask("pause").ok).isTrue()
            d.playback.sessionPlayer.play()
            d.run(maxOf(1, away))
            if (awake || away > 0) d.connectAgain()
            d.run(10)
            assertWithMessage("$how: ${d.describe()}").that(d.session.playing).isTrue()
            assertWithMessage("$how: ${d.describe()}").that(d.session.activeDevice).isEqualTo(if (plays) "test-desk-0001" else "test-player-01")
            assertWithMessage("$how: ${d.describe()}").that(d.sounds).isEqualTo(!plays)
            if (!plays) agree(d, plays = true)
        }
    }

    // ---------------------------------------------------------------- it stops here by itself (rule T9)

    /** Nothing sounds, and the session does not say so either; pressed again, it plays. */
    private fun staysSilent(d: PlayerDesk, how: String) {
        val sound = d.sound()
        d.run(20)
        assertWithMessage("$how: ${d.describe()}").that(sound).doesNotContain(true)
        assertWithMessage("$how: ${d.describe()}").that(d.sounds).isFalse()
        assertWithMessage("$how: ${d.describe()}").that(d.session.playing).isFalse()
    }

    private fun playsWhenAsked(d: PlayerDesk, how: String) {
        d.playback.resume()
        d.until("$how: it plays", within = 20) { d.sounds }
        d.run(5)
        agree(d, plays = true)
    }

    @Test
    fun whatWasPressedToPlayEndsWhenTheMusicStopsHere() {
        for (dead in listOf(false, true)) for (elsewhere in listOf("", "there", "gone")) for (after in listOf(1.0, 5.0)) desk { d ->
            val how = "dead $dead, the other device $elsewhere, after $after s"
            d.other()
            playing(d)
            d.playback.pause()
            d.run(3)
            if (dead) d.deadLine() else d.cutConnect()
            d.playback.resume()
            d.run(after)
            d.stopsByItself()
            if (dead) d.refuseConnect(3_600)
            d.run(10)
            if (elsewhere != "") {
                assertThat(d.ask("transfer", buildJsonObject { put("to", "test-desk-0001"); put("play", true) }).ok).isTrue()
                d.run(30)
                assertThat(d.ask("pause").ok).isTrue()
                if (elsewhere == "gone") d.wait { d.other().stop() }
            }
            val place = d.session.positionMs
            d.connectAgain()
            staysSilent(d, how)
            assertWithMessage(how).that(d.session.activeDevice).isEqualTo(mapOf("" to "test-player-01", "there" to "test-desk-0001")[elsewhere])
            if (elsewhere != "") assertWithMessage(how).that(d.session.positionMs).isEqualTo(place) // (where the other one left it)
            if (elsewhere != "there") return@desk playsWhenAsked(d, how)
            d.playback.resume()
            d.until("it plays there") { d.session.playing }
        }
    }

    @Test
    fun aPlaceAskedForStandsWhenTheMusicStopsHere() {
        for (elsewhere in listOf(false, true)) desk { d ->
            d.other()
            playing(d)
            d.playback.pause()
            d.run(3)
            d.cutConnect()
            d.playback.resume()
            d.run(1)
            d.playback.seek(80.0)
            d.run(1)
            d.stopsByItself()
            if (elsewhere) assertThat(d.ask("transfer", buildJsonObject { put("to", "test-desk-0001"); put("play", false) }).ok).isTrue()
            d.connectAgain()
            staysSilent(d, "$elsewhere")
            assertWithMessage("$elsewhere").that(d.session.positionMs / 1000.0).isWithin(3.0).of(80.0)
        }
    }

    @Test
    fun itStopsHereWhileTheServerIsToldOfThePlay() = desk { d ->
        var told = 0
        for (step in 0..18) {
            val wait = step * 0.25
            d.farAway(0.0)
            playing(d)
            d.playback.pause()
            d.run(3)
            d.farAway(0.5)
            d.cutConnect()
            d.playback.resume()
            d.playback.seek(40.0)
            d.run(1)
            d.letIn()
            d.link!!.client.reconnectNow()
            d.run(wait)
            if (d.session.playing) told++
            d.stopsByItself()
            d.connected()
            staysSilent(d, "after $wait s")
            assertWithMessage("after $wait s").that(d.status).isEqualTo(PlayerStatus.Error)
        }
        assertThat(told).isIn(Range.closed(1, 18)) // (before the server had it, and after)
    }

    @Test
    fun itStopsHereJustAfterPlayWasPressed() = desk { d ->
        for (step in 0..10) {
            val wait = step * 0.3
            d.farAway(0.0)
            playing(d)
            d.playback.pause()
            d.run(3)
            d.farAway(1.0)
            d.playback.resume()
            d.run(wait)
            d.stopsByItself()
            staysSilent(d, "after $wait s")
            assertWithMessage("after $wait s").that(d.status).isEqualTo(PlayerStatus.Error)
            // what somebody presses after that is another matter
            assertThat(d.ask("play").ok).isTrue()
            d.until("tried again", within = 20) { d.sounds }
        }
    }

    @Test
    fun afterItStoppedHereTheSessionIsFollowedStill() = desk { d ->
        d.other()
        for (step in 0..12) for (before in listOf(0.1, 0.3, 0.5)) {
            val how = "${step * 0.25} s, $before s"
            d.farAway(0.0)
            playing(d)
            d.playback.pause()
            d.run(3)
            d.farAway(0.5)
            d.cutConnect()
            d.playback.resume()
            d.run(1)
            d.letIn()
            d.link!!.client.reconnectNow()
            d.run(step * 0.25)
            assertThat(d.ask("next").ok).isTrue()
            d.run(before)
            if (d.song == d.album.trackIds[0]) d.stopsByItself()
            d.connected()
            d.run(20)
            assertWithMessage("$how: ${d.describe()}").that(d.song).isEqualTo(d.session.current?.trackId)
            assertWithMessage("$how: ${d.describe()}").that(d.sounds).isEqualTo(d.session.playing)
        }
    }

    @Test
    fun aSongAskedForBeforeTheMusicStoppedDoesNotBeginLater() {
        val b = 1
        // (before the connection is gone, while the song waits for another one, and after it was said that it cannot be done)
        for (heardThere in listOf(false, true)) for (grace in listOf(1, 600)) for ((away, stops) in listOf(1 to -1, 8 to -1, 8 to 1, 8 to 5)) desk(graceSeconds = grace) { d ->
            val how = "heard there $heardThere, grace $grace s, away $away s, it stops after $stops s"
            playing(d)
            d.deadLine(heardThere = heardThere)
            d.playback.next()
            d.run(1)
            if (stops < 0) d.stopsByItself()
            d.refuseConnect(away)
            d.until("the connection is gone") { !d.link!!.isConnected }
            if (stops >= 0) {
                d.run(stops.toDouble())
                d.stopsByItself()
            }
            d.run(away.toDouble())
            d.connected()
            staysSilent(d, how)
            assertWithMessage(how).that(d.session.current?.trackId).isEqualTo(d.album.trackIds[if (heardThere) b else 0])
            assertWithMessage(how).that(d.song).isEqualTo(d.session.current?.trackId)
            playsWhenAsked(d, how)
        }
    }

    @Test
    fun afterItStoppedInTheBackgroundTheServerIsNotTriedForEver() = desk(graceSeconds = 10) { d ->
        playing(d)
        d.background(true)
        d.cutConnect()
        d.run(80)
        assertThat(d.link!!.isAwake).isTrue() // (it plays)
        d.stopsByItself()
        d.run(500)
        assertThat(d.link!!.isAwake).isTrue() // the server is to hear where
        d.run(120)
        assertThat(d.link!!.isAwake).isFalse()
        val at = d.position
        d.letIn()
        d.run(5)
        assertThat(d.link!!.isConnected).isFalse()
        // looked at again, it tells
        d.background(false)
        d.until("connected") { d.link!!.isConnected }
        staysSilent(d, "opened")
        assertThat(d.session.positionMs / 1000.0).isWithin(3.0).of(at)
        playsWhenAsked(d, "opened")
    }

    // ---------------------------------------------------------------- the line

    @Test
    fun aSongThatEndsOnADeadConnectionIsFollowedByTheNext() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playback.play(PlayContext("album", d.album.id, "A"), d.album.trackIds.take(2), a, startIndex = 0)
        d.untilPlaying(a)
        d.run(d.seconds(a) - 6)
        d.toasts.clear()
        d.deadLine() // and nobody knows
        d.untilPlaying(b)
        d.until("the session is there, too", within = 90) { d.session.current?.trackId == b } // (up to 30 s until it is given up)
        d.run(5)
        agree(d, plays = true)
        assertThat(d.counted).containsExactly(a)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun aSongDoneUnheardIsNotPlayedWhenTheOldOneIsOver() = desk(graceSeconds = 1) { d ->
        val list = d.album.trackIds
        d.playback.play(PlayContext("album", d.album.id, "A"), list.take(2), list[0], startIndex = 0)
        d.untilPlaying(list[0])
        d.run(5)
        d.deadLine(heardThere = true)
        d.playback.next()
        d.until("done there") { d.session.current?.trackId == list[1] }
        d.refuseConnect(3_600)
        d.until("the session stopped") { !d.session.playing }
        d.run(10)
        assertThat(d.song).isEqualTo(list[0])
        assertThat(d.sounds).isTrue()
        d.playback.exo.let { it.seekTo(it.duration - 3_000) }
        d.run(3)
        d.playback.exo.let { it.seekTo(it.duration - 3_000) } // (the next one was loaded early)
        d.until("all is over") { d.playback.exo.playbackState == Player.STATE_ENDED }
        d.connectAgain()
        staysSilent(d, "over")
    }

    @Test
    fun anAlbumPickedInSilenceAndDoneUnheardIsNotPlayedLater() {
        for (away in listOf(2, 8)) desk(graceSeconds = 1) { d ->
            val other = another(d)
            playing(d)
            d.playback.pause()
            d.run(3)
            d.deadLine(heardThere = true)
            d.playAlbum(other)
            d.until("done there") { d.session.current?.trackId == other.trackIds[0] }
            d.refuseConnect(away)
            d.until("the session stopped") { !d.session.playing }
            d.connected()
            staysSilent(d, "$away s")
            assertThat(d.song).isEqualTo(other.trackIds[0])
            assertThat(d.said()).hasSize(1) // (it was not done, as far as anybody can tell)
        }
    }

    @Test
    fun aPlaceInTheOldSongIsNotOneInTheNew() {
        for (paused in listOf(false, true)) desk { d ->
            val b = d.album.trackIds[1]
            playing(d)
            d.deadLine(heardThere = true)
            d.playback.next()
            d.until("done there") { d.session.current?.trackId == b }
            d.cutConnect()
            if (paused) d.playback.pause()
            d.playback.seek(50.0)
            d.run(0.5)
            assertThat(d.position).isGreaterThan(49.0)
            d.connectAgain()
            d.until("the next song", within = 20) { d.song == b }
            d.run(5)
            agree(d, plays = !paused)
            assertWithMessage("paused $paused").that(d.position).isLessThan(20.0)
            assertWithMessage("paused $paused").that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPlaceAskedForRightBehindTheNextSongIsNotOneInThat() {
        for (what in listOf("next", "album", "previous", "next at the end")) for (far in listOf(0.3, 2.0)) for (between in listOf(0.0, 0.2)) desk { d ->
            val how = "$what, $far s away, $between s between"
            val songs = d.album.trackIds
            val was = when (what) {
                "previous" -> songs[1]
                "next at the end" -> songs.last()
                else -> songs[0]
            }
            d.playAlbum(d.album, at = songs.indexOf(was))
            d.untilPlaying(was)
            d.run(1)
            d.farAway(far)
            when (what) {
                "album" -> d.playAlbum(another(d))
                "previous" -> d.playback.previous()
                else -> d.playback.next()
            }
            d.run(between)
            assertWithMessage(how).that(d.song).isEqualTo(was)
            d.playback.seek(50.0)
            if (what in listOf("next", "album")) d.until("$how: another song", within = 60) { d.song != was && d.sounds }
            d.run(12)
            // (the list is over, or the song has begun again, being three seconds old when that comes to the server: in the song it
            // was pressed for, or nowhere)
            if (what in listOf("previous", "next at the end")) {
                assertWithMessage("$how: ${d.describe()}").that(d.song == was && d.position >= 49 || d.position < 20).isTrue()
                agree(d, plays = d.session.playing, far)
                return@desk
            }
            assertWithMessage("$how: ${d.describe()}").that(d.song).isEqualTo(if (what == "next") songs[1] else another(d).trackIds[0])
            assertWithMessage("$how: ${d.describe()}").that(d.position).isLessThan(20.0)
            agree(d, plays = true, far)
            assertWithMessage(how).that(d.askedFor("seek")).isEqualTo(0)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPlaceRightBehindTheSameSongOnceMoreIsGoneTo() {
        for (what in listOf("the same album", "previous")) for (paused in listOf(true, false)) for (far in listOf(0.1, 0.7, 1.9)) for (between in listOf(0.0, 0.4)) desk { d ->
            if (paused && what == "previous") return@desk // (it stays paused)
            val how = "$what, paused $paused, $far s away, $between s between"
            playing(d)
            if (paused) d.playback.pause()
            d.run(3)
            d.farAway(far)
            d.run(4)
            if (what == "previous") d.playback.previous() else d.playAlbum()
            d.run(between)
            d.playback.seek(50.0)
            var last = 0.0
            var back = 0
            d.until("$how: a while", within = 60) {
                if (last >= 49 && d.position < last - 1) back++
                last = d.position
                last >= 65
            }
            assertWithMessage("$how: ${d.describe()}").that(back).isEqualTo(0)
            agree(d, plays = true, far)
            assertWithMessage(how).that(d.askedFor("seek")).isEqualTo(1)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun whatIsPressedAfterAPlaceDoesNotWaitForIt() = desk { d ->
        val (a, b, c) = d.album.trackIds
        playing(d)
        d.farAway(1.9)
        d.playback.next()
        d.playback.seek(50.0)
        d.playback.pause()
        d.until("the pause is there", within = 5) { d.askedFor("pause") == 1 } // (after the answer to `next` it would take 5.7 s)
        d.run(10)
        assertThat(d.song).isEqualTo(b)
        agree(d, plays = false, far = 1.9)
        assertThat(d.position).isLessThan(5.0)
        // on a dead connection, and another song after it
        for (last in listOf(1.0, 4.0, 7.0, 11.0)) {
            d.farAway(0.0)
            playing(d)
            d.deadLine()
            d.playback.next()
            d.run(0.3)
            d.playback.pause()
            d.run(0.3)
            d.playback.seek(50.0)
            d.run(last)
            d.playback.next()
            d.run(0.3)
            if (last < 9) d.anotherLine() // (after ten seconds without an answer it has one by itself)
            d.run(30)
            agree(d, plays = true)
            assertWithMessage("$last s").that(d.song).isEqualTo(c)
            assertWithMessage("$last s").that(d.said()).isEmpty()
        }
    }

    @Test
    fun aSongBeginsAgainThoughTheAppSawNothingOfThePlaceBeforeThat() {
        // (it sounds just before the place is asked for, or still loads)
        for (loads in listOf(400, 1_600)) for (first in listOf("previous", "the same album")) for (last in listOf("previous", "the same album")) desk { d ->
            val how = "$first, a place, $last, loads for $loads ms"
            fun ask(what: String) = if (what == "previous") d.playback.previous() else d.playAlbum()
            playing(d)
            d.slow("stream", loads / PlayerDesk.SPEED.toInt())
            ask(first)
            d.run(0.5)
            d.playback.seek(80.0)
            ask(last)
            d.run(0.01) // (they go out)
            Thread.sleep(30) // the app is busy for a moment: both answers are there when it looks, and the session is at 0 as before
            d.run(10)
            assertWithMessage("$how: ${d.describe()}").that(d.position).isLessThan(13.0)
            agree(d, plays = true)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPlaceThatIsKnownIsNotGoneToAgain() {
        for (far in listOf(0.4, 1.0, 2.0)) for (later in listOf(1.0, 60.0)) desk { d ->
            val how = "$far s away, paused $later s after the place"
            playing(d)
            d.farAway(far)
            d.run(5)
            d.playback.seek(80.0)
            val jumps = d.jumps()
            d.run(later)
            d.playback.pause()
            d.run(1)
            d.playback.resume()
            d.run(20)
            assertWithMessage("$how: ${d.describe()}").that(jumps).isEmpty()
            agree(d, plays = true, far)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPauseThatIsHeardOfLateDoesNotTakeTheMusicBack() = desk { d ->
        playing(d)
        d.farAway(2.0)
        d.run(5)
        d.playback.seek(80.0)
        val jumps = d.jumps()
        d.run(1)
        d.playback.pause()
        d.run(1)
        d.playback.resume()
        d.run(2.8)
        Thread.sleep(60) // the app is busy as the session of the pause comes, and that what was said of it came too late
        d.run(20)
        assertWithMessage(d.describe()).that(jumps).isEmpty()
        agree(d, plays = true, 2.0)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun theStartOfTheSongIsGoneToOnceThoughThePlaceIsAnsweredLate() = desk { d ->
        playing(d)
        d.playAlbum()
        d.run(0.5)
        d.playback.pause()
        d.run(3)
        d.farAway(0.3)
        d.slow("stream", 300 / PlayerDesk.SPEED.toInt())
        d.lateAnswer("seek", 0.4) // (it sounds at the place by then, and what is said of that has not come back)
        val jumps = d.jumps()
        d.playback.seek(80.0)
        d.playAlbum()
        d.run(0.01) // (they go out)
        Thread.sleep(50) // the app is busy for a moment: it sees the session only as it is after both
        d.run(20)
        assertWithMessage(d.describe()).that(jumps.size).isAtMost(2) // (to the place, and to the start)
        assertWithMessage(d.describe()).that(d.position).isLessThan(25.0)
        agree(d, plays = true)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun aSongAskedForAfterAPlaceBeginsAtItsStart() {
        for (first in listOf("previous", "the same album", "")) for (last in listOf("next", "album", "the same album")) for (far in listOf(0.05, 0.4, 1.9)) desk { d ->
            val how = "$first, a place, $last, $far s away"
            playing(d)
            d.farAway(far)
            d.slow("stream", 400 / PlayerDesk.SPEED.toInt()) // (it still loads at that place, perhaps, when the song begins)
            d.run(3)
            val between = minOf(0.1, far / 2)
            if (first == "previous") d.playback.previous() else if (first != "") d.playAlbum()
            d.run(between)
            d.playback.seek(80.0)
            d.run(between)
            when (last) {
                "next" -> d.playback.next()
                "album" -> d.playAlbum(another(d))
                else -> d.playAlbum()
            }
            d.run(3 * far + 10)
            val song = when (last) {
                "next" -> d.album.trackIds[1]
                "album" -> another(d).trackIds[0]
                else -> d.album.trackIds[0]
            }
            assertWithMessage("$how: ${d.describe()}").that(d.song).isEqualTo(song)
            assertWithMessage("$how: ${d.describe()}").that(d.position).isLessThan(12 + 3 * far)
            assertWithMessage("$how: ${d.describe()}").that(d.sounds).isTrue()
            agree(d, plays = true, far)
            // (near by, the first answer may be there before the place is asked for)
            if (far > 0.1) assertWithMessage(how).that(d.askedFor("seek")).isEqualTo(if (first == "") 1 else 0)
            assertWithMessage(how).that(d.said()).isEmpty()
        }
    }

    @Test
    fun aPlaceStaysWhenTheSongBeforeItIsGivenUp() = desk { d ->
        playing(d)
        d.deadLine()
        d.playback.next()
        d.run(0.3)
        d.playback.seek(50.0)
        d.refuseConnect(3_600)
        d.run(12)
        assertThat(d.said()).containsExactly("正在重新连接服务器，稍后再试。")
        val jumps = d.jumps()
        d.connectAgain()
        d.run(10)
        assertThat(d.song).isEqualTo(d.album.trackIds[0])
        assertThat(d.position).isGreaterThan(65.0)
        assertThat(jumps).isEmpty()
        agree(d, plays = true)
    }

    @Test
    fun aPlaceThatHasWaitedIsNotOneOnAnotherDevice() = desk { d ->
        d.other()
        playing(d)
        d.farAway(1.0)
        d.playback.previous()
        d.playback.seek(80.0)
        d.run(0.2)
        assertThat(d.ask("transfer", buildJsonObject { put("to", "test-desk-0001"); put("play", true) }).ok).isTrue()
        d.run(10)
        assertThat(d.sounds).isFalse()
        assertThat(d.askedFor("previous")).isEqualTo(1)
        assertThat(d.askedFor("seek")).isEqualTo(0)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun previousThatWasDoneIsNotSaidToHaveNoAnswer() = desk { d ->
        val (a, b, c) = d.album.trackIds
        for (times in 1..2) {
            d.playAlbum(d.album, at = 2)
            d.untilPlaying(c)
            d.run(8) // (the first time it begins again)
            d.toasts.clear()
            d.deadLine(heardThere = true)
            repeat(times) { d.playback.previous() }
            d.until("done there") { d.askedFor("previous") == times * (times + 1) / 2 }
            d.anotherLine()
            d.run(10)
            assertThat(d.song).isEqualTo(if (times == 1) c else b)
            assertThat(d.position).isLessThan(30.0)
            agree(d, plays = true)
            assertWithMessage("$times").that(d.said()).isEmpty()
        }
        d.playback.previous()
        d.playback.previous()
        d.until("as before") { d.song == a }
    }

    @Test
    fun aSongThatIsOnByItselfIsNotBegunAgain() = desk(graceSeconds = 10) { d ->
        val (a, b) = d.album.trackIds
        playing(d)
        d.playback.seek(d.seconds(a) - 20.0)
        d.run(4)
        d.deadLine(heardThere = true)
        d.playback.next()
        d.until("done there") { d.session.current?.trackId == b }
        d.refuseConnect(100_000)
        d.untilPlaying(b) // the player went on to it
        d.run(25)
        assertThat(d.session.playing).isFalse()
        val sound = d.sound()
        val jumps = d.jumps()
        val at = d.position
        d.connectAgain()
        d.run(10)
        assertThat(sound).isEmpty()
        assertThat(jumps).isEmpty()
        assertThat(d.position).isGreaterThan(at + 8)
        assertThat(d.song).isEqualTo(b)
        agree(d, plays = true)
        assertThat(d.askedFor("next")).isEqualTo(1)
    }

    @Test
    fun aPlaceInTheSongOnAnotherDeviceIsNotOneInItsNext() = desk { d ->
        val b = d.album.trackIds[1]
        d.other()
        playing(d)
        assertThat(d.ask("transfer", buildJsonObject { put("to", "test-desk-0001"); put("play", true) }).ok).isTrue()
        d.until("shown here") { d.playback.elsewhere }
        d.cutConnect()
        assertThat(d.ask("next").ok).isTrue()
        d.playback.seek(90.0)
        d.connectAgain()
        d.run(5)
        assertThat(d.song).isEqualTo(b)
        assertThat(d.session.positionMs).isLessThan(20_000)
        assertThat(d.askedFor("seek")).isEqualTo(0)
        // the same song still: it goes there
        d.cutConnect()
        d.playback.seek(90.0)
        d.connectAgain()
        d.until("there") { d.session.positionMs == 90_000L }
        assertThat(d.said()).isEmpty()
    }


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
    fun theAlbumDoesNotSoundUntilThePauseBehindItIsThere() {
        // (the pause is told of the song before first, and comes to the server a while after the album)
        for (apart in listOf(2.0, 3.0, 4.0)) for (far in listOf(0.0, 0.3)) for (before in listOf("nothing", "a seek without a connection", "nobody's")) desk { d ->
            val other = another(d)
            playing(d)
            if (before == "nobody's") {
                d.playback.pause()
                d.background(true)
                d.run(70)
                d.background(false)
                d.until("connected") { d.link!!.isConnected }
                d.run(3)
                assertThat(d.link!!.session.activeDevice).isNull()
            }
            if (before != "nothing") d.cutConnect()
            if (before == "a seek without a connection") d.playback.seek(60.0)
            d.farAway(far)
            d.oneByOne(apart)
            d.playAlbum(other)
            d.playback.pause()
            val sound = d.sound()
            if (before != "nothing") d.connectAgain()
            val says = "$apart s apart, $far s away, before it: $before"
            d.until("the album, $says") { d.song == other.trackIds[0] }
            d.oneByOne(0.0)
            d.run(30) // (until all that was said is there)
            assertWithMessage("$says: ${d.describe()}").that(sound).doesNotContain(true)
            agree(d, plays = false)
            assertWithMessage(says).that(d.said()).isEmpty()
            d.farAway(0.0)
            // the pause held that album, and not what is asked for now
            d.playAlbum(d.album, at = 1)
            d.until("the next one, $says", within = 30) { d.song == d.album.trackIds[1] && d.sounds }
            d.run(5)
            agree(d, plays = true)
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
    fun playAndAtOnceAPlaceInTheSong() = desk(graceSeconds = 60) { d -> // (should the other device's goodbye get lost)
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
            val far = one(0.0, 0.05, 0.3, 0.7, 1.2, 1.9)
            d.farAway(far)
            val did = mutableListOf("$far s away")
            var ends = setOf(true) // whether it may play at the end
            var silent = false // it was paused, and nothing to play was asked for since
            val sounded = mutableListOf<String>() // all the same
            var begun: Long? = null // when a song was asked for, and no place after it
            d.playback.exo.addListener(object : Player.Listener {
                override fun onIsPlayingChanged(isPlaying: Boolean) {
                    if (isPlaying && silent) sounded += "after ${did.size}"
                }
            })
            for (i in 1..10) {
                // (what comes right behind something to play is what goes wrong most easily)
                val behind = did.getOrNull(did.size - 2) in listOf("play", "next", "album", "again")
                val what = if (behind && r.nextBoolean()) one("pause", "unplug", "seek", "far seek", "again")
                else one("pause", "play", "seek", "unplug", "unplug", "play", "drop", "back", "back", "dead", "mute", "add", "next", "album", "again", "far seek", "sleep")
                did += what
                if (what in listOf("play", "next", "album", "again")) silent = false
                if ("seek" in what) begun = null else if (what in listOf("next", "album", "again")) begun = SystemClock.elapsedRealtime()
                when (what) {
                    "pause" -> { d.playback.pause(); ends = setOf(false) }
                    "play" -> { d.playback.resume(); ends = setOf(true) }
                    // (without an answer it may have been done or not; and in a session that is nobody's `next` plays nothing)
                    "next" -> { d.playback.next(); ends = ends + true }
                    "album" -> { d.playAlbum(other); ends = ends + true }
                    "again" -> { d.playAlbum(); ends = ends + true }
                    // (when nothing plays, or is to, it is nothing)
                    "unplug" -> { ends = if (d.playback.exo.playWhenReady || d.link!!.asksToPlay) setOf(false) else ends + false; d.unplug() }
                    "far seek" -> d.playback.seek(60.0 + r.nextInt(10))
                    "seek" -> d.playback.seek(5.0 + r.nextInt(10))
                    "drop" -> d.refuseConnect(10_000)
                    "back" -> { d.letIn(); d.link!!.client.reconnectNow() }
                    // (it says goodbye when nothing has played here for a minute)
                    "sleep" -> { d.background(true); d.run(if (silent) 75 else 5) }
                    "dead" -> d.deadLine()
                    "mute" -> d.deadLine(heardThere = true)
                    "add" -> d.ask("stopAfterCurrent", buildJsonObject { put("on", false) })
                }
                if (ends == setOf(false)) silent = true
                val wait = one(0.0, 0.05, 0.1, 0.3, 0.6, 1.2, 2.5, 5.0, 9.0)
                did += "$wait"
                d.run(wait)
            }
            d.background(false)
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
                assertThat(sounded).isEmpty()
                // (when the user was told that it was not done, or may not be, the song before may be on)
                begun?.takeIf { d.toasts.isEmpty() }?.let { assertThat(d.position).isLessThan((SystemClock.elapsedRealtime() - it) / 1000.0 + 2) }
            }.onFailure { wrong += "$at: ${it.message?.lines()?.joinToString(" ")}" }
        }
        assertWithMessage(wrong.joinToString("\n")).that(wrong).isEmpty()
    }

    private companion object {
        /** Who may pause what plays here. */
        val PAUSES = listOf("pressed", "headphones", "another app")
    }
}
