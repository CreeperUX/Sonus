package com.creeperux.sonus.playback

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.creeperux.sonus.core.PlayContext
import com.creeperux.sonus.core.PlaybackOrder
import com.google.common.truth.Truth.assertThat
import com.google.common.truth.Truth.assertWithMessage
import org.junit.Test
import org.junit.runner.RunWith

/** The player by itself, with a server that has no Sonus Connect: the demo server without using its session. */
@RunWith(AndroidJUnit4::class)
class OwnPlaybackTest {
    private fun desk(test: (PlayerDesk) -> Unit) = PlayerDesk(connect = false).use(test)

    @Test
    fun aPlayCountsWhenHalfOfItWasHeardAndEachTimeAgain() = desk { d ->
        val a = d.album.trackIds[0]
        d.playback.setOrder(PlaybackOrder.RepeatTrack)
        d.playAlbum()
        d.untilPlaying(a)
        d.playback.seek(d.seconds(a) * 0.6)
        d.run(10)
        assertThat(d.scrobbled).isEmpty() // jumped past the middle, not heard
        d.playback.seek(0.0)
        d.run(d.seconds(a) / 2)
        d.until("counted") { d.scrobbled.isNotEmpty() }
        assertThat(d.scrobbled).containsExactly(a)
        d.run(d.seconds(a) + 15) // to its end, and past the middle once more
        d.until("counted again") { d.scrobbled.size > 1 }
        assertWithMessage(d.describe()).that(d.scrobbled).containsExactly(a, a)
    }

    @Test
    fun theNextSongFollowsAndIsAPlayOfItsOwn() = desk { d ->
        val (a, b) = d.album.trackIds
        d.playAlbum()
        d.untilPlaying(a)
        d.playback.seek(d.seconds(a) - 10.0)
        d.untilPlaying(b)
        d.run(d.seconds(b) / 2 + 10)
        d.until("counted") { d.scrobbled.isNotEmpty() }
        assertThat(d.scrobbled).containsExactly(b)
    }

    @Test
    fun aSongWhoseFileIsGoneIsSkippedAndNamed() = desk { d ->
        val (album, at) = d.broken
        d.playAlbum(album, at)
        d.untilPlaying(album.trackIds[at + 1])
        assertThat(d.toasts.single().text).isEqualTo("无法播放“${d.title(album.trackIds[at])}”，已跳到下一首。")
    }

    @Test
    fun afterTheLastSongThereIsNothingToSkipTo() = desk { d ->
        val (album, at) = d.broken
        val gone = album.trackIds[at]
        d.playback.play(PlayContext("search", "x", "X"), listOf(gone), gone)
        d.until("it stops") { d.status == PlayerStatus.Error }
        assertThat(d.playback.state.value.error).isEqualTo("无法播放“${d.title(gone)}”，后面没有歌曲了。")
        assertThat(d.toasts.single().actionLabel).isEqualTo("重试")
    }

    @Test
    fun aServerThatIsGoneLeavesTheSongWhereItIsUntilItIsTriedAgain() = desk { d ->
        val a = d.album.trackIds[0]
        d.playAlbum()
        d.untilPlaying(a)
        d.playback.seek(40.0)
        d.run(5)
        d.offline(true)
        d.playback.exo.stop() // what it had loaded is used up
        d.playback.exo.prepare()
        d.until("it stops") { d.status == PlayerStatus.Error }
        assertThat(d.song).isEqualTo(a)
        d.playback.seek(90.0) // where to go on from
        d.offline(false)
        d.toasts.single().action!!()
        d.untilPlaying(a)
        assertThat(d.position).isGreaterThan(88.0)
    }

    @Test
    fun aServerThatNeverAnswersIsGoneToo() = desk { d ->
        val a = d.album.trackIds[0]
        d.hang()
        d.playAlbum()
        d.run(8)
        assertThat(d.status).isEqualTo(PlayerStatus.Loading)
        d.until("it stops, long before the stream would give up", within = 30) { d.status == PlayerStatus.Error }
        assertThat(d.playback.state.value.error).isEqualTo("连不上服务器，“${d.title(a)}”停在这里。")
    }

    @Test
    fun aNetworkThatWasAwayForAMomentIsNoMatter() = desk { d ->
        val a = d.album.trackIds[0]
        d.playAlbum()
        d.untilPlaying(a)
        d.playback.seek(40.0)
        d.run(5)
        d.breakStreams() // the stream fails, and the server is there: tried once more, at the same place
        d.playback.exo.stop()
        d.playback.exo.prepare()
        d.run(20)
        assertWithMessage(d.describe()).that(d.status).isEqualTo(PlayerStatus.Playing)
        assertThat(d.song).isEqualTo(a)
        assertThat(d.position).isGreaterThan(44.0)
        assertThat(d.toasts).isEmpty()
    }

    @Test
    fun playWithNothingLoadedStartsWithTheSongsQueuedByHandElseTheLikedOnes() = desk { d ->
        val c = d.album.trackIds[2]
        d.playback.queueAdd(listOf(c))
        d.until("said") { d.toasts.map { it.text } == listOf("已加入播放队列") }
        d.playback.togglePlay()
        d.untilPlaying(c)
    }

    @Test
    fun withNothingQueuedTheLikedSongsPlay() = desk { d ->
        d.playback.togglePlay()
        d.until("something plays") { d.status == PlayerStatus.Playing }
        assertThat(d.playback.state.value.context!!.id).isEqualTo("liked")
        assertThat(d.song).isIn(d.music.playlist("liked")!!.entries)
    }
}
