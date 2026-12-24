package com.creeperux.sonus.session

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.creeperux.sonus.core.PlaylistEdits.Copy
import com.creeperux.sonus.core.SubsonicClient
import com.creeperux.sonus.playback.PlayerDesk
import com.google.common.truth.Truth.assertThat
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Test
import org.junit.runner.RunWith

/** Playlists and likes, against the demo server, with another device that changes them too. */
@RunWith(AndroidJUnit4::class)
class MusicSessionTest {
    /** A playlist of songs 0 to 5, seen from here and as another device has it. */
    private class Lists(val d: PlayerDesk) {
        val s = d.music
        val songs = s.lib.tracks.map { it.id }.take(30)
        val other: SubsonicClient = d.elsewhere()
        val id = d.wait { s.createPlaylist("清晨", songs.take(6)) }.id
        val here get() = s.playlist(id)!!.entries.map(songs::indexOf)
        val there get() = d.wait { other.getPlaylist(id) { it.jsonObject["id"]!!.jsonPrimitive.content } }.entries.map(songs::indexOf)
        fun copy(song: Int, at: Int) = Copy(songs[song], at)
        fun remove(song: Int, at: Int) = d.wait { s.removeFromPlaylist(id, at, songs[song]) }
        fun move(song: Copy, next: Copy?) = d.wait { s.movePlaylistSong(id, song, next) }
    }

    private fun lists(test: (Lists) -> Unit) = PlayerDesk(connect = false).use { test(Lists(it)) }

    @Test
    fun twoSongsRemovedOneRightAfterTheOther() = lists { l ->
        l.d.slow("updatePlaylist", 60)
        l.d.wait { coroutineScope { listOf(async { l.s.removeFromPlaylist(l.id, 1, l.songs[1]) }, async { l.s.removeFromPlaylist(l.id, 3, l.songs[3]) }).awaitAll() } }
        assertThat(l.there).containsExactly(0, 2, 4, 5).inOrder()
        assertThat(l.here).isEqualTo(l.there)
    }

    @Test
    fun aNewNameStaysThoughASongIsRemovedMeanwhile() = lists { l ->
        l.d.slow("updatePlaylist", 60)
        l.d.wait {
            coroutineScope {
                listOf(async { l.s.removeFromPlaylist(l.id, 1, l.songs[1]) }, async { l.s.renamePlaylist(l.id, "傍晚") }).awaitAll()
            }
        }
        assertThat(l.s.playlist(l.id)!!.name).isEqualTo("傍晚")
        assertThat(l.here).containsExactly(0, 2, 3, 4, 5).inOrder()
        assertThat(l.there).containsExactly(0, 2, 3, 4, 5).inOrder()
    }

    @Test
    fun whatAnotherDeviceChangedStaysAndTheSongThatWasMeantIsTheOne() = lists { l ->
        l.d.wait { l.other.updatePlaylist(l.id, removeIndexes = listOf(0)) }
        l.remove(2, at = 2) // (as it is shown here still)
        assertThat(l.there).containsExactly(1, 3, 4, 5).inOrder()
        l.d.wait { l.other.updatePlaylist(l.id, add = listOf(l.songs[20])) }
        l.move(l.copy(1, 0), next = l.copy(4, 2))
        assertThat(l.there).containsExactly(3, 1, 4, 5, 20).inOrder()
        assertThat(l.here).isEqualTo(l.there)
        l.move(l.copy(3, 0), next = null)
        assertThat(l.there).containsExactly(1, 4, 5, 20, 3).inOrder()
    }

    @Test
    fun aRemovalTakenBackPutsTheSongBackNotTheListOfBefore() = lists { l ->
        val undo = l.remove(2, at = 2)!!
        l.d.wait { l.other.updatePlaylist(l.id, add = listOf(l.songs[20]), removeIndexes = listOf(0)) }
        l.d.wait { undo() }
        assertThat(l.there).containsExactly(1, 2, 3, 4, 5, 20).inOrder()
        assertThat(l.here).isEqualTo(l.there)
    }

    @Test
    fun aSongThatIsGoneIsSaidToBe() = lists { l ->
        l.d.wait { l.other.updatePlaylist(l.id, removeIndexes = listOf(2)) }
        assertThat(l.remove(2, at = 2)).isNull()
        assertThat(l.move(l.copy(2, 2), next = l.copy(0, 0))).isFalse()
        l.d.run(1)
        assertThat(l.d.toasts.map { it.text }).containsExactly("这首歌已经不在“清晨”里了。", "这首歌已经不在“清晨”里了。")
        assertThat(l.here).containsExactly(0, 1, 3, 4, 5).inOrder() // and it is shown as it is
    }

    @Test
    fun aSongAnotherDeviceAddedIsNotAddedAgain() = lists { l ->
        l.d.wait { l.other.updatePlaylist(l.id, add = listOf(l.songs[20])) }
        val adding = l.d.wait { l.s.addToPlaylist(l.id, listOf(l.songs[20], l.songs[21])) }
        assertThat(adding.held).containsExactly(l.songs[20])
        assertThat(l.there).containsExactly(0, 1, 2, 3, 4, 5, 20, 21).inOrder()
    }

    @Test
    fun aLikeThatIsRefusedIsNoneAndNothingElseIsSaid() = lists { l ->
        val t = l.s.lib.tracks.first { !it.liked }
        val liked = l.s.lib.tracks.first { it.liked }
        l.d.refuse("star")
        l.d.refuse("unstar")
        assertThat(l.d.wait { l.s.addToPlaylist("liked", listOf(t.id)) }.new).isEmpty()
        assertThat(l.d.wait { l.s.removeFromPlaylist("liked", 0, liked.id) }).isNull()
        l.d.run(1)
        assertThat(t.liked).isFalse()
        assertThat(liked.liked).isTrue()
        assertThat(l.d.toasts.all { it.isError }).isTrue()
    }
}
