package com.creeperux.sonus.playback

import android.content.Context
import android.content.Intent
import android.media.AudioManager
import androidx.media3.common.Player
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.creeperux.sonus.core.PlayContext
import com.creeperux.sonus.core.PlaybackOrder
import com.creeperux.sonus.core.connect.SessionResume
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
import org.robolectric.Shadows.shadowOf

/** The player as the active device of the user's session, against the demo server (docs/protocol/connect.md). */
@RunWith(AndroidJUnit4::class)
class SessionPlaybackTest {
    private fun PlayerDesk.said() = toasts.map { it.text }

    private fun context(album: String, ids: List<String>, start: String) = buildJsonObject {
        putJsonObject("context") { put("kind", "album"); put("id", album); put("label", "X") }
        putJsonArray("ids") { ids.forEach { add(JsonPrimitive(it)) } }
        put("startId", start)
    }

    private fun desk(old: Boolean = false, graceMs: Int = 60_000, test: (PlayerDesk) -> Unit) = PlayerDesk(old = old, graceMs = graceMs).use(test)

    @Test
    fun theServerCountsWhatWasHeardAlsoOfASongThePlayerWentOnToByItself() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(d.seconds(a) / 2 - 15)
        assertThat(d.counted).isEmpty()
        d.run(30)
        assertThat(d.counted).containsExactly(a)
        d.untilPlaying(b)
        d.until("the session follows") { d.session.current?.trackId == b }
        d.run(d.seconds(b) / 2 + 15)
        assertWithMessage(d.describe()).that(d.counted).containsExactly(a, b).inOrder()
        assertThat(d.scrobbled).isEmpty()
        assertThat(d.music.lib.track(a)!!.lastPlayed!!).isGreaterThan(System.currentTimeMillis() - 600_000) // seen here at once
    }

    @Test
    fun jumpingOverHalfOfASongIsNoPlay() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(5)
        d.playback.pause()
        d.until("paused") { !d.session.playing }
        d.run(300) // time that goes by while it is paused is not heard, whatever is done meanwhile
        d.playback.seek(d.seconds(a) - 20.0)
        d.run(2)
        d.playback.resume()
        d.untilPlaying(b)
        assertThat(d.counted).isEmpty()
        assertThat(d.scrobbled).isEmpty()
    }

    @Test
    fun aSongThatEndsWhileTheConnectionIsLostIsNotPlayedAgain() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(d.seconds(a) - 25)
        d.cutConnect()
        d.untilPlaying(b)
        d.run(30)
        d.connectAgain()
        val at = d.position
        assertThat(at).isGreaterThan(29.0)
        d.until("the session is at the song that plays") { d.session.current?.trackId == b && d.session.positionMs > 10_000 }
        d.run(5)
        assertThat(d.song).isEqualTo(b)
        assertThat(d.position).isAtLeast(at) // it was not taken back to where the session thought it was
        d.run(d.seconds(b) / 2 - 10)
        assertWithMessage(d.describe()).that(d.counted).containsExactly(a, b).inOrder()
        assertThat(d.scrobbled).isEmpty()
    }

    @Test
    fun twoSongsThatEndMeanwhileAreBothSaid() = desk { d ->
        val (a, b, c) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(d.seconds(a) - 25)
        d.cutConnect()
        d.untilPlaying(b)
        d.until("the second song is over, too") { !d.sounds && d.position > d.seconds(b) - 5 }
        d.connectAgain()
        d.untilPlaying(c) // once the session has come through both
        assertThat(d.session.current?.trackId).isEqualTo(c)
        assertThat(d.counted).containsExactly(a, b).inOrder()
        assertThat(d.scrobbled).isEmpty()
    }

    @Test
    fun aSessionThatStoppedMeanwhileIsTakenUpAgainWhereTheDeviceIs() = desk(graceMs = 300) { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(d.seconds(a) - 25)
        d.cutConnect()
        d.until("the session stopped") { d.session.activeDevice == null }
        d.untilPlaying(b)
        d.run(10)
        d.connectAgain()
        d.until("the session is here again, at the song that plays") { d.session.let { it.activeDevice != null && it.playing && it.current?.trackId == b } }
        assertThat(d.position).isGreaterThan(5.0)
        assertThat(d.sounds).isTrue()
    }

    @Test
    fun whatAnotherDevicePlaysMeanwhileStopsThisOneAndTheSongItWentOnToIsCountedHere() = desk(graceMs = 300) { d ->
        val (a, b) = d.album.trackIds
        d.other()
        d.playAlbum()
        d.untilPlaying(a)
        d.run(d.seconds(a) - 25)
        d.cutConnect()
        d.until("the session stopped") { d.session.activeDevice == null }
        d.untilPlaying(b)
        assertThat(d.ask("next").ok).isTrue()
        assertThat(d.ask("next").ok).isTrue()
        assertThat(d.ask("play").ok).isTrue()
        d.run(d.seconds(b) / 2 + 10)
        assertThat(d.scrobbled).isEmpty() // it may still get its number
        d.connectAgain()
        d.until("silent") { !d.sounds && d.playback.elsewhere }
        d.until("counted") { d.scrobbled.isNotEmpty() }
        assertThat(d.scrobbled).containsExactly(b) // it never got a number
        assertThat(d.counted).containsExactly(a)
    }

    @Test
    fun aPauseWithoutAConnectionStands() = desk { d ->
        val a = d.album.trackIds[0]
        d.playAlbum()
        d.untilPlaying(a)
        d.run(10)
        d.cutConnect()
        d.playback.pause()
        d.run(10)
        d.playback.seek(60.0)
        d.connectAgain()
        d.until("the session is paused where the device is") { d.session.let { !it.playing && it.positionMs in 59_000..61_000 } }
        d.run(5)
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.sounds).isFalse()
    }

    @Test
    fun nextPressedInASongItWentOnToDuringALossIsTheOneAfterThat() = desk { d ->
        val (a, b, c) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(d.seconds(a) - 20)
        d.refuseConnect(25)
        d.untilPlaying(b)
        d.run(10)
        d.playback.next() // (this tries the connection again)
        begins(d, c)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun aCommandGivenMeanwhileWins() = desk { d ->
        val a = d.album.trackIds[0]
        d.other()
        d.playAlbum()
        d.untilPlaying(a)
        d.run(5)
        d.cutConnect()
        assertThat(d.ask("pause").ok).isTrue()
        assertThat(d.sounds).isTrue()
        d.connectAgain()
        d.until("paused here, too") { !d.sounds && d.status == PlayerStatus.Paused }
        d.run(5)
        assertThat(d.session.playing).isFalse()
    }

    @Test
    fun aSongWhoseFileIsGoneIsSkippedAndNamed() = desk { d ->
        val (album, at) = d.broken
        d.playAlbum(album, at)
        d.untilPlaying(album.trackIds[at + 1])
        d.until("said") { d.toasts.isNotEmpty() }
        assertThat(d.said().single()).isEqualTo("无法播放“${d.title(album.trackIds[at])}”，已跳到下一首。")
        assertThat(d.session.playing).isTrue()
    }

    @Test
    fun aSongThatFailsWhileTheSessionIsPausedStaysUntilPlayIsPressed() = desk { d ->
        val (album, at) = d.broken
        val gone = album.trackIds[at]
        d.other()
        // another device plays it, and playback comes here paused
        assertThat(d.ask("playContext", context(album.id, album.trackIds, gone)).ok).isTrue()
        assertThat(d.ask("transfer", buildJsonObject { put("to", "test-player-01"); put("play", false) }).ok).isTrue()
        d.until("it cannot play") { d.status == PlayerStatus.Error }
        d.run(20)
        assertThat(d.session.current?.trackId).isEqualTo(gone) // the session was not made to skip it
        assertThat(d.toasts).isEmpty()
        assertThat(d.ask("play").ok).isTrue()
        d.untilPlaying(album.trackIds[at + 1]) // tried again, and skipped now
        d.until("said") { d.toasts.isNotEmpty() }
        assertThat(d.said().single()).startsWith("无法播放“${d.title(gone)}”")
    }

    @Test
    fun aServerThatIsGoneIsNoSongThatCannotPlay() = desk { d ->
        val a = d.album.trackIds[0]
        d.playAlbum()
        d.untilPlaying(a)
        d.playback.seek(30.0)
        d.run(5)
        d.offline(true)
        d.playback.exo.stop() // what it had loaded is used up: the stream has to be opened again
        d.playback.exo.prepare()
        d.until("it stops, and says why") { d.status == PlayerStatus.Error }
        assertThat(d.playback.state.value.error).isEqualTo("连不上服务器，“${d.title(a)}”停在这里。")
        assertThat(d.song).isEqualTo(a)
        val at = d.position
        assertThat(at).isGreaterThan(30.0)
        d.offline(false)
        d.until("the session heard that it is paused") { !d.session.playing }
        assertThat(d.session.current?.trackId).isEqualTo(a)
        d.run(5)
        assertThat(d.status).isEqualTo(PlayerStatus.Error) // it waits to be tried again
        // another device moves the place it goes on from, and presses play
        assertThat(d.ask("seek", buildJsonObject { put("positionMs", 90_000) }).ok).isTrue()
        assertThat(d.ask("play").ok).isTrue()
        d.untilPlaying(a)
        assertThat(d.position).isGreaterThan(88.0)
        d.run(3)
        assertThat(d.session.playing).isTrue()
    }

    @Test
    fun tryingAgainHereGoesThroughTheSession() = desk { d ->
        val a = d.album.trackIds[0]
        d.playAlbum()
        d.untilPlaying(a)
        d.run(5)
        d.offline(true)
        d.playback.exo.stop()
        d.playback.exo.prepare()
        d.until("it stops") { d.status == PlayerStatus.Error }
        d.offline(false)
        d.until("the session heard that it is paused") { !d.session.playing }
        d.toasts.last { it.actionLabel == "重试" }.action!!()
        d.untilPlaying(a)
        val rev = d.session.rev
        d.run(10)
        assertThat(d.session.playing).isTrue()
        assertThat(d.session.rev - rev).isAtMost(2) // the two do not chase each other
    }

    @Test
    fun aSongThisLibraryDoesNotHaveYetIsReadAndPlayed() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.forget(b)
        assertThat(d.ask("next").ok).isTrue()
        d.untilPlaying(b)
        assertThat(d.music.lib.track(b)).isNotNull()
        assertThat(d.playback.exo.currentMediaItem!!.mediaId).isEqualTo(b)
    }

    @Test
    fun aServerFromBeforeGetsWhatItGotAndTheDeviceCounts() = desk(old = true) { d ->
        val a = d.album.trackIds[0]
        d.playback.setOrder(PlaybackOrder.ShuffleAlbums)
        d.until("the mode") { d.session.mode == "shuffleAlbums" }
        d.playAlbum()
        d.untilPlaying(a)
        d.run(d.seconds(a) / 2 + 10)
        d.until("scrobbled") { d.scrobbled.isNotEmpty() }
        assertThat(d.scrobbled).containsExactly(a)
        assertThat(d.counted).isEmpty()
    }

    @Test
    fun playWithNothingLoadedStartsWithTheSongsQueuedByHand() = desk { d ->
        val c = d.album.trackIds[2]
        d.playback.queueAdd(listOf(c))
        assertThat(d.toasts).isEmpty() // not before the server has it
        d.until("said") { d.said() == listOf("已加入播放队列") }
        d.playback.togglePlay()
        d.untilPlaying(c)
    }

    @Test
    fun theCopyThatWasPickedPlays() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playback.play(PlayContext("playlist", "x", "X"), listOf(a, b, a, b), a, startIndex = 2)
        d.untilPlaying(a)
        assertThat(d.session.current!!.key).isEqualTo("c2:$a")
    }

    @Test
    fun seeksRightAfterOneAnotherEndWhereTheLastOneWent() = desk { d ->
        val a = d.album.trackIds[0]
        d.playAlbum()
        d.until("loading") { d.song == a }
        for (at in listOf(20.0, 100.0, 40.0, 70.0)) d.playback.seek(at)
        d.untilPlaying(a)
        d.run(8)
        assertThat(d.position).isIn(Range.closed(70.0, 82.0))
        assertThat(d.session.positionMs).isAtLeast(69_900)
    }

    @Test
    fun aListFromAnotherDeviceIsFollowed() = desk { d ->
        val (a, b) = d.album.trackIds
        d.other()
        d.playAlbum()
        d.untilPlaying(a)
        d.ask("playContext", context(d.album.id, d.album.trackIds, b))
        d.untilPlaying(b)
        assertThat(d.session.activeDevice).isEqualTo("test-player-01")
    }

    // ---------------------------------------------------------------- without a connection, and back

    private fun queue(vararg songs: String) = buildJsonObject {
        putJsonArray("ids") { songs.forEach { add(JsonPrimitive(it)) } }
        put("next", false)
    }

    @Test
    fun aPauseWithoutAConnectionStandsThoughASongIsQueuedElsewhere() = desk { d ->
        d.other()
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(10)
        d.cutConnect()
        d.playback.pause()
        d.run(2)
        assertThat(d.ask("add", queue(d.album.trackIds[2])).ok).isTrue()
        d.connectAgain()
        d.until("the session is paused, too") { !d.session.playing }
        d.run(5)
        assertThat(d.sounds).isFalse()
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.playback.queueEntries.first().trackId).isEqualTo(d.album.trackIds[2])
    }

    @Test
    fun theAnswerToThisDevicesOwnReportIsNobodyAskingForSomething() = desk { d ->
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(20)
        d.deadLine(heardThere = true)
        d.run(15) // it said where it is, and the server took it: nobody here knows
        d.cutConnect()
        d.playback.pause()
        d.run(2)
        d.connectAgain()
        d.until("the session is paused, too") { !d.session.playing }
        d.run(5)
        assertThat(d.sounds).isFalse()
    }

    @Test
    fun aSongThatEndedOnADeadConnectionIsNotTakenForTheNextOne() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(d.seconds(a) - 6)
        d.deadLine() // `ended` goes nowhere
        d.untilPlaying(b)
        d.run(3)
        d.until("the connection is given up") { !d.link!!.isConnected }
        d.cutConnect()
        d.playback.pause()
        d.run(2)
        val at = d.position
        d.playback.resume()
        d.untilPlaying(b)
        assertThat(d.position).isWithin(5.0).of(at)
        d.playback.seek(60.0)
        d.run(2)
        assertThat(d.position).isGreaterThan(59.0)
        assertThat(d.song).isEqualTo(b)
        d.connectAgain()
        d.until("the session is there, too") { d.session.let { it.current?.trackId == b && it.playing } }
        d.run(3)
        assertThat(d.song).isEqualTo(b)
        assertThat(d.sounds).isTrue()
    }

    @Test
    fun aDeadConnectionStopsNoPauseAndLosesNoSong() = desk { d ->
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(5)
        d.deadLine()
        d.playback.queueAdd(listOf(d.album.trackIds[2]))
        d.playback.pause()
        d.run(1)
        assertThat(d.sounds).isFalse() // at once
        assertThat(d.said()).isEmpty()
        d.until("connected anew, and told") { d.link!!.isConnected && !d.session.playing && d.toasts.isNotEmpty() }
        d.run(5)
        assertThat(d.sounds).isFalse()
        assertThat(d.said()).containsExactly("已加入播放队列")
        assertThat(d.playback.queueEntries.count { it.manual }).isEqualTo(1)
    }

    @Test
    fun playAfterTheEndWithoutAConnectionBeginsTheSongAgain() = desk { d ->
        val a = d.album.trackIds[0]
        d.playback.play(PlayContext("search", "x", "X"), listOf(a), a)
        d.untilPlaying(a)
        d.playback.seek(d.seconds(a) - 5.0)
        d.until("over") { !d.session.playing && d.status == PlayerStatus.Paused }
        d.cutConnect()
        d.playback.resume()
        d.untilPlaying(a)
        assertThat(d.position).isLessThan(5.0)
        d.connectAgain()
        d.until("the session plays, too") { d.session.playing }
        d.run(3)
        assertThat(d.sounds).isTrue()
    }

    @Test
    fun pausedInTheBackgroundForLongPlayComesBackToTheSession() = desk { d ->
        val a = d.album.trackIds[0]
        d.playAlbum()
        d.untilPlaying(a)
        d.run(20)
        d.background(true)
        d.playback.pause()
        d.run(100)
        assertThat(d.link!!.isAwake).isFalse() // it said goodbye
        d.playback.sessionPlayer.play() // the headset, the notification
        d.untilPlaying(a)
        d.until("the session plays here") { d.session.let { it.playing && it.activeDevice == "test-player-01" } }
        assertThat(d.position).isAtLeast(19.0)
        d.background(false)
        d.run(20)
        assertThat(d.sounds).isTrue()
        assertThat(d.position).isAtLeast(35.0)
    }

    /** Paused, and for so long in the background that this device said goodbye. Answers where it is. */
    private fun asleep(d: PlayerDesk): Double {
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(20)
        d.background(true)
        d.playback.pause()
        d.run(100)
        assertThat(d.link!!.isAwake).isFalse()
        assertThat(d.session.activeDevice).isNull()
        return d.position
    }

    /** Play from sleep, and no connection for so many seconds: it plays by itself, for ten seconds now. */
    private fun playAlone(d: PlayerDesk, refused: Int) {
        d.refuseConnect(refused)
        d.playback.sessionPlayer.play()
        d.until("it plays by itself") { d.sounds }
        d.run(10)
        assertThat(d.sounds).isTrue()
        assertThat(d.link!!.isConnected).isFalse()
    }

    @Test
    fun playFromSleepPlaysOnThoughTheConnectionTakesLong() = desk { d ->
        val at = asleep(d)
        d.refuseConnect(6)
        val sound = d.sound()
        val jumps = d.jumps()
        d.playback.sessionPlayer.play()
        d.run(40)
        assertWithMessage(d.describe()).that(sound).containsExactly(true) // it began, and went on
        assertThat(jumps).isEmpty()
        assertThat(d.position).isIn(Range.closed(at + 20, at + 41))
        // the session is told, and plays where the music is (it is tried again after a second of real time: 16 here)
        d.until("the session is told", within = 60) { d.session.activeDevice == "test-player-01" }
        assertWithMessage(d.describe()).that(sound).containsExactly(true)
        assertThat(jumps).isEmpty()
        assertThat(d.session.activeDevice).isEqualTo("test-player-01")
        assertThat(d.session.playing).isTrue()
        assertThat(d.link!!.session.positionAt(d.link!!.serverNow) / 1000.0).isWithin(3.0).of(d.position)
        assertThat(d.said()).isEmpty()
        d.playback.pause()
        d.until("paused, for the session too") { !d.session.playing }
        assertThat(d.sounds).isFalse()
    }

    @Test
    fun playFromSleepPlaysOnAlsoWhenTheAppWasLookedAtMeanwhile() = desk { d ->
        val at = asleep(d)
        // the app is opened: the session is nobody's by now; and it goes to sleep again
        d.background(false)
        d.until("connected") { d.link!!.isConnected }
        d.run(5)
        d.background(true)
        d.run(100)
        assertThat(d.link!!.isAwake).isFalse()
        assertThat(d.link!!.session.activeDevice).isNull()
        val sound = d.sound()
        playAlone(d, 40)
        assertThat(d.position).isIn(Range.closed(at + 5, at + 25))
        d.until("the session plays here") { d.session.let { it.playing && it.activeDevice == "test-player-01" } }
        d.run(5)
        assertThat(sound).containsExactly(true) // it went on
        assertThat(d.link!!.session.positionAt(d.link!!.serverNow) / 1000.0).isWithin(3.0).of(d.position)
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun whatPlaysAloneCanBePausedAgainBeforeTheSessionKnows() = desk { d ->
        val at = asleep(d)
        playAlone(d, 20) // (it is tried again after 1 and 3 s of real time, 16 and 48 here; a minute after the pause it sleeps)
        d.playback.sessionPlayer.pause()
        val there = d.position
        assertThat(there).isGreaterThan(at + 5)
        val sound = d.sound()
        d.run(60)
        assertThat(sound).isEmpty()
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.position).isWithin(1.0).of(there)
        assertThat(d.session.playing).isFalse()
        assertThat(d.session.positionMs / 1000.0).isWithin(1.0).of(there) // any device goes on from there
    }

    @Test
    fun whatPlaysAloneAndWasPausedIsToldWhenTheAppIsOpenedAgain() = desk { d ->
        val at = asleep(d)
        playAlone(d, 200)
        d.playback.sessionPlayer.pause()
        val there = d.position
        assertThat(there).isGreaterThan(at + 5)
        d.run(300) // longer without a connection than it is tried
        assertThat(d.link!!.isAwake).isFalse()
        d.background(false)
        d.until("connected") { d.link!!.isConnected }
        d.run(10)
        assertWithMessage(d.describe()).that(d.sounds).isFalse()
        assertWithMessage(d.describe()).that(d.position).isWithin(1.0).of(there)
        assertWithMessage(d.describe()).that(d.session.positionMs / 1000.0).isWithin(1.0).of(there)
    }

    /** The other device has the session, and paused it. */
    private fun pausedOnTheOther(d: PlayerDesk) {
        assertThat(d.ask("play").ok).isTrue()
        d.run(3)
        assertThat(d.ask("pause").ok).isTrue()
        assertThat(d.session.activeDevice).isEqualTo("test-desk-0001")
    }

    /** The session plays here, where the music is. */
    private fun isTheSessions(d: PlayerDesk) {
        d.until("the session plays here") { d.session.let { it.playing && it.activeDevice == "test-player-01" } }
        d.run(5)
        assertThat(d.session.current?.trackId).isEqualTo(d.song)
        assertThat(d.link!!.session.positionAt(d.link!!.serverNow) / 1000.0).isWithin(3.0).of(d.position)
        assertThat(d.said()).isEmpty()
    }

    /** What was picked begins, at its start, and not only when what is on is over. */
    private fun begins(d: PlayerDesk, id: String) {
        d.until("$id plays", within = 20) { d.song == id && d.sounds }
        assertThat(d.position).isLessThan(3.0)
    }

    @Test
    fun nextPressedWhileItPlaysAloneBeginsTheNextSong() = desk { d ->
        asleep(d)
        playAlone(d, 8)
        d.playback.sessionPlayer.seekToNext() // (this tries the connection again)
        begins(d, d.album.trackIds[1])
        isTheSessions(d)
        assertThat(d.position).isLessThan(9.0)
    }

    @Test
    fun anAlbumPickedWhileItPlaysAloneBeginsAtItsStart() = desk { d ->
        val other = d.music.lib.albums.first { it.id != d.album.id && it.trackIds.size >= 3 && it.id != d.broken.first.id }
        asleep(d)
        playAlone(d, 8)
        d.playAlbum(other)
        begins(d, other.trackIds[0])
        isTheSessions(d)
        assertThat(d.position).isLessThan(9.0)
    }

    @Test
    fun previousPressedWhileItPlaysAloneGoesBackToTheStart() = desk { d ->
        asleep(d)
        playAlone(d, 8)
        d.playback.sessionPlayer.seekToPrevious()
        d.until("from its start", within = 20) { d.position < 5.0 }
        isTheSessions(d)
        assertThat(d.song).isEqualTo(d.album.trackIds[0])
        assertThat(d.position).isLessThan(12.0)
    }

    @Test
    fun nextPressedWhenItWasPausedAgainAloneShowsTheNextSongAtItsStart() = desk { d ->
        asleep(d)
        playAlone(d, 8)
        d.playback.sessionPlayer.pause()
        d.playback.sessionPlayer.seekToNext()
        d.until("the next song") { d.song == d.album.trackIds[1] }
        d.run(5)
        assertThat(d.sounds).isFalse()
        assertThat(d.position).isLessThan(1.0)
        assertThat(d.session.positionMs).isLessThan(1_000)
    }

    @Test
    fun nextPressedInASongItWentOnToAloneIsTheOneAfterThat() = desk { d ->
        val (a, b, c) = d.album.trackIds
        asleep(d)
        d.refuseConnect(d.seconds(a) - 10)
        d.playback.sessionPlayer.play()
        d.until("gone on by itself") { d.sounds && d.playback.exo.currentMediaItem?.mediaId == b }
        d.run(10)
        assertThat(d.link!!.isConnected).isFalse()
        d.playback.sessionPlayer.seekToNext()
        begins(d, c)
        isTheSessions(d)
        assertThat(d.position).isLessThan(9.0)
    }

    @Test
    fun aPauseStandsThoughThePlayBeforeItStillWaited() = desk { d ->
        asleep(d)
        val sound = d.sound()
        d.refuseConnect(60)
        d.playback.sessionPlayer.play()
        d.run(1)
        d.playback.sessionPlayer.pause()
        d.connectAgain() // before the play is given up
        d.run(20)
        assertThat(sound).isEmpty()
        assertThat(d.session.playing).isFalse()
        assertThat(d.said()).isEmpty()
        d.playback.sessionPlayer.play()
        d.untilPlaying(d.album.trackIds[0])
    }

    /** This device was asleep; the app is open again, and the session is nobody's. */
    private fun lookedAtAgain(d: PlayerDesk) {
        asleep(d)
        d.background(false)
        d.until("connected") { d.link!!.isConnected }
        d.run(5)
        assertThat(d.link!!.session.activeDevice).isNull()
    }

    @Test
    fun aPauseStandsThoughThePlayBeforeItFoundNoServer() = desk { d ->
        lookedAtAgain(d)
        val sound = d.sound()
        d.deadLine()
        d.playback.sessionPlayer.play()
        d.run(1)
        d.playback.sessionPlayer.pause()
        d.anotherLine()
        d.run(10)
        assertThat(sound).isEmpty()
        assertThat(d.session.playing).isFalse()
        assertThat(d.said()).isEmpty()
    }

    @Test
    fun aPauseStandsThoughTheServerHeardOnlyThePlayBeforeIt() = desk { d ->
        lookedAtAgain(d)
        val sound = d.sound()
        d.deadLine(heardThere = true)
        d.playback.sessionPlayer.play()
        d.until("it was heard") { d.session.playing }
        d.deadLine()
        d.playback.sessionPlayer.pause()
        d.anotherLine()
        d.until("the session is paused, too") { !d.session.playing }
        d.run(10)
        assertThat(sound).isEmpty()
        assertThat(d.session.playing).isFalse()
    }

    @Test
    fun pausedInTheNextSongAloneItStaysThere() = desk { d ->
        val (a, b) = d.album.trackIds
        asleep(d)
        d.refuseConnect(100_000)
        d.playback.sessionPlayer.play()
        d.until("gone on by itself") { d.sounds && d.playback.exo.currentMediaItem?.mediaId == b }
        d.run(30)
        d.playback.sessionPlayer.pause()
        val at = d.position
        assertThat(at).isAtLeast(25.0)
        val sound = d.sound()
        d.connectAgain()
        d.until("the session is there") { d.session.current?.trackId == b && !d.session.playing }
        d.run(5)
        assertThat(sound).isEmpty()
        assertThat(d.song).isEqualTo(b)
        assertThat(d.position).isWithin(1.0).of(at)
        assertThat(d.session.positionMs / 1000.0).isWithin(1.0).of(at)
        assertThat(d.counted).containsExactly(a)
        d.playback.sessionPlayer.play()
        d.untilPlaying(b)
        assertThat(d.position).isAtLeast(at - 1)
    }

    @Test
    fun whatPlaysAloneGoesOnThoughAnotherDeviceHasTheSessionPaused() = desk { d ->
        val at = asleep(d)
        val sound = d.sound()
        val jumps = d.jumps()
        playAlone(d, 100_000)
        pausedOnTheOther(d)
        d.connectAgain()
        isTheSessions(d)
        assertThat(sound).containsExactly(true)
        assertThat(jumps).isEmpty()
        assertThat(d.position).isAtLeast(at + 15)
    }

    @Test
    fun playFromSleepPlaysHereAlsoWhenAnotherDeviceHasTheSessionPaused() = desk { d ->
        val at = asleep(d)
        pausedOnTheOther(d)
        d.playback.sessionPlayer.play() // connected at once
        d.untilPlaying(d.album.trackIds[0])
        isTheSessions(d)
        assertThat(d.position).isAtLeast(at + 2)
    }

    /** The other device played the session last, and is gone; this one plays by itself for a while, on a dead line. */
    private fun startedAgainAlone(d: PlayerDesk) {
        val a = d.album.trackIds[0]
        assertThat(d.ask("playContext", context(d.album.id, d.album.trackIds, a)).ok).isTrue()
        d.run(20)
        assertThat(d.ask("pause").ok).isTrue()
        d.wait { d.other().stop() }
        d.until("the session is nobody's") { d.link!!.session.let { it.activeDevice == null && it.lastDevice?.id == "test-desk-0001" } }
        d.run(5)
        d.deadLine()
        d.refuseConnect(60)
        d.playback.togglePlay()
        d.untilPlaying(a)
        d.run(30)
    }

    @Test
    fun whatPlaysAloneGoesOnThoughAnotherDevicePlayedLast() = desk { d ->
        startedAgainAlone(d)
        val sound = d.sound()
        val jumps = d.jumps()
        val at = d.position
        assertThat(at).isAtLeast(45.0)
        d.connectAgain()
        isTheSessions(d)
        assertThat(sound).isEmpty()
        assertThat(jumps).isEmpty()
        assertThat(d.position).isAtLeast(at + 4)
    }

    @Test
    fun whatPlaysAloneGoesOnWhenTheConnectionIsLostAgainAsItIsSaid() = desk { d ->
        startedAgainAlone(d)
        val sound = d.sound()
        d.farAway(1.0)
        d.connectAgain()
        d.cutConnect() // before anything was answered
        d.run(20)
        assertThat(sound).isEmpty()
        d.farAway(0.0)
        d.connectAgain()
        isTheSessions(d)
        assertThat(sound).isEmpty()
    }

    @Test
    fun whatAnotherDeviceAsksForWhileTheSessionIsToldWins() = desk { d ->
        asleep(d)
        d.other()
        playAlone(d, 100_000)
        d.farAway(1.0)
        d.connectAgain() // what is said now gets there in a second
        assertThat(d.ask("seek", buildJsonObject { put("positionMs", 90_000) }).ok).isTrue()
        isTheSessions(d)
        assertThat(d.position).isIn(Range.closed(90.0, 105.0))
    }

    @Test
    fun aSongHeardAloneAfterTheAppWasLookedAtIsCounted() = desk { d ->
        val a = d.album.trackIds[0]
        lookedAtAgain(d)
        d.background(true)
        d.run(100)
        assertThat(d.link!!.isAwake).isFalse()
        d.refuseConnect(100_000)
        d.playback.sessionPlayer.play()
        d.until("it plays by itself") { d.sounds }
        d.run(d.seconds(a) * 6 / 10)
        assertThat(d.counted).isEmpty()
        d.connectAgain()
        d.until("it is counted") { d.counted.isNotEmpty() }
        d.until("the next song") { d.song == d.album.trackIds[1] }
        d.run(5)
        assertThat(d.counted).containsExactly(a) // once
        assertThat(d.scrobbled).isEmpty() // (not by this device)
    }

    @Test
    fun aPlayWhoseAnswerWasLostDoesNotJumpAhead() = desk { d ->
        lookedAtAgain(d)
        val at = d.position
        d.deadLine(heardThere = true)
        d.playback.resume()
        d.until("it plays by itself") { d.sounds }
        assertThat(d.position).isWithin(1.5).of(at)
        val jumps = d.jumps()
        val sound = d.sound()
        d.until("the connection is given up, and there is another one", within = 60) { d.link!!.session.playing }
        d.run(5)
        assertThat(jumps).isEmpty()
        assertThat(sound).isEmpty()
        isTheSessions(d)
    }

    @Test
    fun whatPlaysAloneStopsForAnotherDevicesPlayback() = desk { d ->
        asleep(d)
        playAlone(d, 40)
        assertThat(d.ask("play").ok).isTrue() // the session was nobody's: the other device has it now
        d.until("it stops here") { !d.sounds }
        d.run(10)
        assertThat(d.sounds).isFalse()
        assertThat(d.playback.elsewhere).isTrue()
        assertThat(d.session.activeDevice).isEqualTo("test-desk-0001")
        assertThat(d.session.playing).isTrue()
    }

    @Test
    fun whatPlaysAloneKeepsItsPlaceThoughTheSessionWasMoved() = desk { d ->
        val at = asleep(d)
        val sound = d.sound()
        val jumps = d.jumps()
        playAlone(d, 40)
        assertThat(d.ask("seek", buildJsonObject { put("positionMs", 90_000) }).ok).isTrue() // (it stays nobody's)
        d.until("the session plays here") { d.session.let { it.playing && it.activeDevice == "test-player-01" } }
        d.run(5)
        assertThat(sound).containsExactly(true)
        assertThat(jumps).isEmpty()
        assertThat(d.position).isAtLeast(at + 10)
        assertThat(d.link!!.session.positionAt(d.link!!.serverNow) / 1000.0).isWithin(3.0).of(d.position)
    }

    @Test
    fun playFromSleepPlaysTheSongTheSessionHasNow() = desk { d ->
        asleep(d)
        playAlone(d, 40)
        assertThat(d.ask("next").ok).isTrue()
        assertThat(d.session.activeDevice).isNull()
        d.untilPlaying(d.album.trackIds[1])
        d.until("the session plays here") { d.session.let { it.playing && it.activeDevice == "test-player-01" } }
        assertThat(d.session.current?.trackId).isEqualTo(d.album.trackIds[1])
        assertThat(d.position).isLessThan(10.0)
    }

    @Test
    fun aHelloSaysWhatPlaysHereAlsoWhatWasAskedForDuringTheLoss() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(10)
        val key = d.session.current!!.key
        d.cutConnect()
        d.playback.pause()
        assertThat(d.playback.resumeState(7)).isEqualTo(SessionResume(7, false, (d.playback.exo.currentPosition), key))
        d.playback.resume()
        val r = d.playback.resumeState(7)!!
        assertThat(r.playing).isTrue()
        assertThat(r.key).isEqualTo(key)
        d.connectAgain()
        // while a song loads, and while one that this library does not have is being read
        d.slow("stream", 4_000 / PlayerDesk.SPEED.toInt())
        d.slow("getSong", 4_000 / PlayerDesk.SPEED.toInt())
        d.forget(b)
        d.playback.queueJump(d.playback.queueEntries[0].id)
        d.until("the next song") { d.link!!.session.current?.trackId == b }
        for (i in 1..3) {
            val s = d.playback.resumeState(8)!!
            assertWithMessage(d.describe()).that(s.playing).isTrue()
            assertThat(s.key).isEqualTo(d.link!!.session.current!!.key)
            d.run(2)
        }
        d.untilPlaying(b)
    }

    @Test
    fun whatIsAskedForWithoutAConnectionIsDoneInItsOrder() = desk { d ->
        val (a, b, c) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.refuseConnect(2)
        d.until("the connection is gone") { !d.link!!.isConnected }
        for (song in listOf(c, a, b)) d.playback.queueAdd(listOf(song))
        assertThat(d.waiting).isEqualTo(3)
        assertThat(d.saidToSession).doesNotContain("add")
        d.until("connected again") {
            d.link!!.client.reconnectNow()
            d.link!!.isConnected
        }
        d.until("all three are there") { d.playback.queueEntries.count { it.manual } == 3 }
        assertThat(d.playback.queueEntries.filter { it.manual }.map { it.trackId }).containsExactly(c, a, b).inOrder()
    }

    @Test
    fun aListOfThousandsGetsTheTimeToGoOutOnASlowNetwork() = desk { d ->
        d.farAway(7.0) // the answer comes after 14 s: a short command is given up before
        val songs = d.album.trackIds
        val fields = queue(*Array(9_000) { songs[it % songs.size] })
        val r = d.wait { d.link!!.client.command("add", fields) }
        assertWithMessage("${r.code} ${r.message}").that(r.arrived).isTrue()
        assertThat(d.link!!.isConnected).isTrue()
    }

    // ---------------------------------------------------------------- pauses

    @Test
    fun aPauseStandsThoughAnotherDevicesChangeWasOnItsWay() = desk { d ->
        d.other()
        d.farAway(1.0)
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(15)
        val sound = d.sound()
        assertThat(d.ask("add", queue(d.album.trackIds[2])).ok).isTrue() // that session, a second away, plays
        d.playback.pause()
        d.run(12)
        assertThat(sound).containsExactly(false)
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.session.playing).isFalse()
        // and what somebody else asks for later is done
        assertThat(d.ask("play").ok).isTrue()
        d.untilPlaying(d.album.trackIds[0])
    }

    @Test
    fun playAndPausePressedQuicklyEndAsTheLastOne() = desk { d ->
        d.farAway(1.0)
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(15)
        d.playback.pause()
        d.run(4)
        d.playback.resume() // (the session that plays again is there after two seconds)
        d.run(1)
        d.playback.pause()
        val sound = d.sound()
        d.run(12)
        assertThat(sound).doesNotContain(true)
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.session.playing).isFalse()
        d.playback.resume()
        d.untilPlaying(d.album.trackIds[0])
        d.run(5)
        d.playback.pause()
        d.playback.resume()
        assertThat(d.sounds).isTrue() // taken back at once
        val then = d.sound()
        d.run(12)
        assertThat(then).isEmpty()
        assertThat(d.session.playing).isTrue()
    }

    @Test
    fun playPressedOnceMoreOnASlowNetworkDoesNotGoBackInTheSong() = desk { d ->
        d.farAway(1.5)
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(4)
        val jumps = d.jumps()
        d.playback.resume() // (a headset's play, say: the session's clock begins anew, where it has come to)
        d.run(6)
        assertThat(d.session.positionMs).isGreaterThan(3_000)
        assertThat(jumps).isEmpty()
        assertThat(d.sounds).isTrue()
    }

    @Test
    fun aPauseAfterASeekWhoseAnswerWasLostStands() = desk { d ->
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(15)
        d.deadLine(heardThere = true)
        d.slow("stream", 3_000 / PlayerDesk.SPEED.toInt()) // (it does not play there before the connection is gone)
        d.playback.seek(80.0)
        d.run(1)
        d.cutConnect()
        d.playback.pause()
        d.run(2)
        val sound = d.sound()
        d.connectAgain()
        d.run(6)
        assertThat(sound).isEmpty()
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.position).isWithin(3.0).of(81.0)
        assertThat(d.session.playing).isFalse()
        assertThat(d.session.positionMs / 1000.0).isWithin(3.0).of(81.0)
    }

    @Test
    fun theLastSeekWinsOverOneThatWasOnItsWay() = desk { d ->
        d.other()
        d.farAway(1.0)
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(15)
        assertThat(d.ask("seek", buildJsonObject { put("positionMs", 30_000) }).ok).isTrue()
        d.playback.seek(100.0)
        d.run(12)
        assertThat(d.position).isIn(Range.closed(100.0, 114.0))
        assertThat(d.session.positionMs).isAtLeast(100_000)
    }

    @Test
    fun aPauseWhileTheServerIsAskedWhetherItIsThereStands() = desk { d ->
        d.other()
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(20)
        d.slow("ping", 2_000 / PlayerDesk.SPEED.toInt()) // 2 s
        d.breakStreams()
        d.playback.exo.stop()
        d.playback.exo.prepare()
        d.until("the stream failed") { d.playback.exo.playerError != null }
        assertThat(d.ask("pause").ok).isTrue()
        d.run(30)
        assertThat(d.sounds).isFalse()
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.session.playing).isFalse()
        d.playback.resume()
        d.untilPlaying(d.album.trackIds[0])
    }

    @Test
    fun draggingThePositionAfterTheLastSongMakesNoSound() = desk { d ->
        val a = d.album.trackIds[0]
        d.playback.play(PlayContext("search", "x", "X"), listOf(a), a)
        d.untilPlaying(a)
        d.playback.seek(d.seconds(a) - 5.0)
        d.until("over") { !d.session.playing && d.status == PlayerStatus.Paused }
        val sounded = d.sound()
        d.playback.seek(30.0)
        d.run(10)
        assertThat(sounded).isEmpty()
        d.playback.resume()
        d.untilPlaying(a)
        assertThat(d.position).isAtLeast(30.0)
    }

    @Test
    fun aSongThatArrivesPausedLeavesNothingLoading() = desk { d ->
        val (a, b) = d.album.trackIds
        d.other()
        d.playAlbum()
        d.untilPlaying(a)
        d.run(10)
        d.cutConnect()
        assertThat(d.ask("next").ok).isTrue()
        assertThat(d.ask("pause").ok).isTrue()
        d.connectAgain()
        d.until("the other song") { d.song == b }
        d.run(5)
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.sounds).isFalse()
        d.playback.togglePlay()
        d.untilPlaying(b)
    }

    private val app get() = ApplicationProvider.getApplicationContext<Context>()
    private val audio get() = app.getSystemService(Context.AUDIO_SERVICE) as AudioManager

    @Test
    fun headphonesPulledOutWhileASongLoadsPauseIt() = desk { d ->
        d.other()
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.slow("stream", 400)
        d.playback.queueJump(d.playback.queueEntries[1].id)
        d.until("loading") { d.status == PlayerStatus.Loading && d.playback.exo.playbackState == Player.STATE_BUFFERING }
        app.sendBroadcast(Intent(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
        d.until("paused, for the session too") { d.status == PlayerStatus.Paused && !d.session.playing }
        d.run(30)
        assertThat(d.ask("add", queue(d.album.trackIds[0])).ok).isTrue() // the session changes: no reason to play
        d.run(5)
        assertThat(d.sounds).isFalse()
        assertThat(d.session.playing).isFalse()
    }

    @Test
    fun headphonesPulledOutWhileASongIsReadPauseIt() {
        for (paused in listOf(false, true)) desk { d ->
            val (a, b) = d.album.trackIds
            d.playAlbum()
            d.untilPlaying(a)
            if (paused) d.unplug()
            d.run(2)
            assertThat(d.sounds).isEqualTo(!paused)
            d.slow("getSong", 8_000 / PlayerDesk.SPEED.toInt())
            d.forget(b)
            val sound = d.sound()
            d.playback.queueJump(d.playback.queueEntries[0].id)
            d.until("the next song") { d.status == PlayerStatus.Loading && d.song == b }
            d.unplug()
            d.run(20)
            assertWithMessage("$paused: ${d.describe()}").that(sound).doesNotContain(true)
            assertThat(d.status).isEqualTo(PlayerStatus.Paused)
            assertThat(d.session.playing).isFalse()
            d.playback.resume()
            d.untilPlaying(b)
        }
    }

    @Test
    fun headphonesPulledOutStayPausedThoughAnotherDevicesChangeWasOnItsWay() = desk { d ->
        d.other()
        d.farAway(2.0)
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(15)
        val sound = d.sound()
        assertThat(d.ask("add", queue(d.album.trackIds[2])).ok).isTrue()
        app.sendBroadcast(Intent(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
        d.run(12)
        assertThat(sound).containsExactly(false) // not a note from the phone's speaker
        assertThat(d.status).isEqualTo(PlayerStatus.Paused)
        assertThat(d.session.playing).isFalse()
    }

    @Test
    fun aSoundThatIsRefusedIsAPause() = desk { d ->
        shadowOf(audio).setNextFocusRequestResponse(AudioManager.AUDIOFOCUS_REQUEST_FAILED)
        d.playAlbum()
        d.until("paused, for the session too") { d.status == PlayerStatus.Paused && d.session.let { it.current != null && !it.playing } }
        assertThat(d.sounds).isFalse()
    }

    @Test
    fun aCallHoldsTheSongWhereItIs() = desk { d ->
        d.other()
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(10)
        val told = focus()
        told.onAudioFocusChange(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT)
        d.run(60)
        val at = d.position
        assertThat(d.ask("add", queue(d.album.trackIds[2])).ok).isTrue() // the session has run on, and changes
        d.run(3)
        told.onAudioFocusChange(AudioManager.AUDIOFOCUS_GAIN)
        d.until("it goes on") { d.sounds }
        d.run(3)
        assertThat(d.position).isWithin(6.0).of(at)
        assertThat(d.session.positionMs).isLessThan(20_000)
    }

    @Test
    fun anAppThatTakesTheSoundForGoodDuringACallPausesIt() = desk { d ->
        d.other()
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(10)
        val told = focus()
        told.onAudioFocusChange(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT)
        d.run(5)
        told.onAudioFocusChange(AudioManager.AUDIOFOCUS_LOSS)
        d.until("paused, for the session too") { d.status == PlayerStatus.Paused && !d.session.playing }
        assertThat(d.ask("add", queue(d.album.trackIds[2])).ok).isTrue()
        d.run(5)
        assertThat(d.sounds).isFalse()
    }

    /** What the system tells the player of the sound. */
    private fun focus(): AudioManager.OnAudioFocusChangeListener {
        val asked = shadowOf(audio).lastAudioFocusRequest
        return asked.listener ?: asked.audioFocusRequest!!.let { it.javaClass.getMethod("getOnAudioFocusChangeListener").invoke(it) as AudioManager.OnAudioFocusChangeListener }
    }

    /** What it had loaded is used up, and more takes so many seconds. */
    private fun waitForData(d: PlayerDesk, seconds: Int) {
        d.slow("stream", seconds * 1_000 / PlayerDesk.SPEED.toInt())
        d.playback.exo.stop()
        d.playback.exo.prepare()
        d.until("it waits") { !d.sounds }
    }

    @Test
    fun aPauseWhileItWaitsForDataIsWhereItWasHeard() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.run(10)
        val at = d.position
        waitForData(d, 20)
        d.run(8)
        d.playback.pause()
        d.until("the session is paused, too") { !d.session.playing }
        d.run(30)
        assertThat(d.session.positionMs / 1000.0).isWithin(3.0).of(at)
        assertThat(d.position).isWithin(3.0).of(at)
        // the same before the first sound of a song
        d.playback.queueJump(d.playback.queueEntries[0].id)
        d.until("the next song") { d.song == b && d.session.playing }
        d.run(8)
        assertThat(d.sounds).isFalse()
        d.playback.pause()
        d.until("paused again") { !d.session.playing }
        d.run(30)
        assertThat(d.session.positionMs).isLessThan(1_000)
        assertThat(d.position).isLessThan(1.0)
        val jumps = d.jumps()
        d.playback.resume()
        d.untilPlaying(b)
        d.run(2)
        assertThat(jumps).isEmpty()
        assertThat(d.position).isLessThan(5.0)
    }

    @Test
    fun aSongThatWaitedForDataGoesOnWhereItWas() = desk { d ->
        d.other()
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(10)
        val at = d.position
        waitForData(d, 9)
        d.until("it plays on") { d.sounds }
        assertThat(d.ask("add", queue(d.album.trackIds[2])).ok).isTrue() // any change of the session, whose clock ran on
        d.run(3)
        assertThat(d.position).isWithin(6.0).of(at)
        assertThat(d.session.positionMs / 1000.0).isWithin(6.0).of(at)
        // and one that comes while it waits
        val then = d.position
        waitForData(d, 9)
        assertThat(d.ask("add", queue(d.album.trackIds[2])).ok).isTrue()
        d.until("it plays on") { d.sounds }
        d.run(3)
        assertThat(d.position).isWithin(6.0).of(then)
    }

    @Test
    fun farFromTheServerItsOwnWordsDoNotPullItBack() = desk { d ->
        d.other()
        d.farAway(2.0) // (a command waits 5 s for its answer)
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(15)
        val jumps = d.jumps()
        waitForData(d, 5)
        d.until("it plays on") { d.sounds }
        d.run(70) // (it says where it is every 30 s as well)
        d.playback.seek(120.0)
        d.run(20)
        assertThat(jumps.drop(1)).isEmpty() // but for that one
        assertThat(d.position).isAtLeast(135.0)
        assertThat(d.ask("seek", buildJsonObject { put("positionMs", 30_000) }).ok).isTrue() // somebody else's
        d.run(10)
        assertThat(d.position).isIn(Range.closed(30.0, 45.0))
    }

    // ---------------------------------------------------------------- slow songs, and songs that cannot play

    @Test
    fun aSongThatTakesLongToStartStartsAtItsBeginning() = desk { d ->
        val jumps = d.jumps()
        d.slow("stream", 4_000 / PlayerDesk.SPEED.toInt()) // 4 s
        d.playAlbum()
        d.untilPlaying(d.album.trackIds[0])
        d.run(5)
        assertThat(jumps).isEmpty()
        assertThat(d.position).isLessThan(8.0)
    }

    @Test
    fun afterFiveSongsInARowItStopsAndSaysNoMore() = desk { d ->
        d.noFiles()
        val all = d.music.lib.tracks.map { it.id }.take(20)
        d.playback.play(PlayContext("search", "x", "X"), all, all[0])
        d.until("it stopped") { d.saidToSession.count { it == "failed" } == 5 && !d.session.playing }
        d.run(5)
        assertThat(d.said().last()).endsWith("；连续 5 首都无法播放，已停止播放。")
        val before = d.saidToSession.size
        d.run(60)
        assertThat(d.saidToSession.drop(before)).isEmpty()
        assertThat(d.status).isEqualTo(PlayerStatus.Error) // the sixth: not reported, it waits for somebody to press play
    }

    @Test
    fun oneBadSongOnRepeatStopsWithAnOldServerToo() = desk(old = true) { d ->
        val a = d.album.trackIds[0]
        d.noFiles()
        d.playback.setOrder(PlaybackOrder.RepeatPlaylist)
        d.until("the mode") { d.session.mode == "repeatAll" }
        d.playback.play(PlayContext("search", "x", "X"), listOf(a), a)
        d.until("it stopped") { d.session.let { it.current != null && !it.playing } }
        assertThat(d.saidToSession.count { it == "failed" }).isEqualTo(5)
    }
}
