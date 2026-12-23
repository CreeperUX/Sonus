package com.creeperux.sonus.playback

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.creeperux.sonus.core.PlaybackOrder
import com.google.common.truth.Truth.assertThat
import com.google.common.truth.Truth.assertWithMessage
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject
import org.junit.Test
import org.junit.runner.RunWith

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
        d.playback.play(com.creeperux.sonus.core.PlayContext("playlist", "x", "X"), listOf(a, b, a, b), a, startIndex = 2)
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
        assertThat(d.position).isIn(com.google.common.collect.Range.closed(70.0, 82.0))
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
}
