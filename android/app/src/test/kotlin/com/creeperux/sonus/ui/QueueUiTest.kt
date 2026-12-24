package com.creeperux.sonus.ui

import android.content.Context
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.creeperux.sonus.AppGraph
import com.creeperux.sonus.core.Album
import com.creeperux.sonus.core.LibraryBuilder
import com.creeperux.sonus.core.LibrarySnapshot
import com.creeperux.sonus.core.Login
import com.creeperux.sonus.core.PlayContext
import com.creeperux.sonus.core.SubsonicClient
import com.creeperux.sonus.core.Track
import com.creeperux.sonus.session.MusicSession
import com.creeperux.sonus.session.Toast
import com.creeperux.sonus.ui.screens.QueueView
import com.creeperux.sonus.ui.theme.SonusTheme
import com.google.common.truth.Truth.assertThat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import kotlin.math.sign

/** The queue on the screen (rules Q1, Q2 and M1), with a player that has no server to play from. */
@RunWith(AndroidJUnit4::class)
@Config(qualifiers = "w420dp-h1200dp") // all of it in view
class QueueUiTest {
    @get:Rule
    val compose = createComposeRule()

    private val graph = AppGraph(ApplicationProvider.getApplicationContext<Context>())
    private val songs = (1..5).map { Track(id = "t$it", title = "歌$it", artist = "A", artistId = "ar", album = "X", albumId = "al", albumArtist = "A", number = it, duration = 100.0) }
    private val session = MusicSession(SubsonicClient(Login("http://127.0.0.1:9", "demo", "s", "t"), "Sonus (Test)"), graph.scope)

    @Before
    fun aListPlays() {
        val field = MusicSession::class.java.getDeclaredField("library").apply { isAccessible = true }
        @Suppress("UNCHECKED_CAST")
        (field.get(session) as MutableStateFlow<LibrarySnapshot>).value = LibraryBuilder.group(songs, linkedMapOf<String, Album>())
        graph.playback.attach(session)
        graph.playback.play(PlayContext("playlist", "p", "清晨"), songs.map { it.id }, "t1")
        graph.playback.queueAdd(listOf("t5"))
        compose.setContent {
            SonusTheme {
                CompositionLocalProvider(LocalGraph provides graph, LocalSession provides session, LocalPlayer provides graph.playback, LocalNav provides Navigator()) {
                    Box(Modifier.size(400.dp, 1100.dp)) { QueueView() }
                }
            }
        }
        compose.waitForIdle()
    }

    @After
    fun done() {
        graph.playback.exo.release()
    }

    private val byHand get() = graph.playback.queueEntries.filter { it.manual }.map { it.trackId }
    private val inList get() = graph.playback.queueEntries.filter { !it.manual }.map { it.trackId }

    private fun grip(name: String) = compose.onAllNodesWithContentDescription("拖动“$name”换位置")[0]

    /** Drags a song to a little past the middle of another one's row. */
    private fun drag(name: String, over: String) {
        val by = (grip(over).fetchSemanticsNode().boundsInRoot.center - grip(name).fetchSemanticsNode().boundsInRoot.center).y.let { it + sign(it) * 20 } // (near an edge the list scrolls a little, too)
        grip(name).performTouchInput {
            down(center)
            moveBy(Offset(0f, sign(by) * viewConfiguration.touchSlop))
            repeat(20) { moveBy(Offset(0f, by / 20), delayMillis = 16) }
            up()
        }
    }

    @Test
    fun theSectionsHaveTheirNames() {
        for (text in listOf("正在播放", "接下来播放", "接下来：清晨")) compose.onNodeWithText(text).assertExists()
        assertThat(byHand).containsExactly("t5")
        assertThat(inList).containsExactly("t2", "t3", "t4", "t5").inOrder()
    }

    @Test
    fun aSongIsDraggedOverTheLineIntoTheOtherSection() {
        drag("歌2", over = "歌5") // over the line, and over the song that is there
        compose.waitForIdle()
        assertThat(byHand).containsExactly("t2", "t5").inOrder()
        assertThat(inList).containsExactly("t3", "t4", "t5").inOrder()
        drag("歌3", over = "歌4")
        compose.waitForIdle()
        assertThat(inList).containsExactly("t4", "t3", "t5").inOrder()
    }

    @Test
    fun theGripMovesASongAPlaceAtATimeOverTheLineToo() {
        fun step(name: String, label: String) = grip(name).fetchSemanticsNode().config[SemanticsActions.CustomActions].single { it.label == label }.let { compose.runOnUiThread { it.action() } }
        step("歌4", "上移")
        step("歌4", "上移") // (nothing was drawn between the two)
        compose.waitForIdle()
        assertThat(inList).containsExactly("t4", "t2", "t3", "t5").inOrder()
        step("歌4", "上移") // over the line
        compose.waitForIdle()
        assertThat(byHand).containsExactly("t5", "t4").inOrder()
        step("歌4", "下移")
        compose.waitForIdle()
        assertThat(inList).containsExactly("t4", "t2", "t3", "t5").inOrder()
    }

    @Test
    fun theMenuOfASongThatWaits() {
        compose.onNodeWithText("歌3").performTouchInput { longClick() }
        compose.waitForIdle()
        for (text in listOf("立即播放", "从队列中移除", "上移", "下移", "下一首播放", "加入歌单", "开始电台", "喜欢", "查看艺人", "查看专辑", "属性")) {
            assertThat(compose.onAllNodesWithText(text).fetchSemanticsNodes()).hasSize(1)
        }
        compose.onNodeWithTag("menu-MoveUp").performClick()
        compose.waitForIdle()
        assertThat(inList).containsExactly("t3", "t2", "t4", "t5").inOrder()
    }

    @Test
    fun clearingTheSongsQueuedByHandCanBeTakenBack() {
        val said = mutableListOf<Toast>()
        val job = graph.scope.launch { session.toast.collect { said += it } }
        compose.waitForIdle()
        graph.playback.queueClear(manual = true)
        compose.waitForIdle()
        assertThat(byHand).isEmpty()
        compose.onNodeWithText("接下来播放").assertDoesNotExist()
        said.single().action!!()
        assertThat(byHand).containsExactly("t5")
        job.cancel()
    }
}
