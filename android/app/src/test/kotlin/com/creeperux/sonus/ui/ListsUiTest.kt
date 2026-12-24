package com.creeperux.sonus.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.creeperux.sonus.core.MenuItem
import com.creeperux.sonus.core.Menus
import com.creeperux.sonus.ui.components.ActionMenu
import com.creeperux.sonus.ui.components.Grip
import com.creeperux.sonus.ui.components.Reorder
import com.creeperux.sonus.ui.components.RoundButton
import com.creeperux.sonus.ui.components.rememberReorder
import com.creeperux.sonus.ui.theme.SonusTheme
import com.google.common.truth.Truth.assertThat
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** The parts lists are made of: rows dragged by their grip, menus, buttons that are on or off, and asking before signing out. */
@RunWith(AndroidJUnit4::class)
class ListsUiTest {
    @get:Rule
    val compose = createComposeRule()

    private lateinit var reorder: Reorder<String>
    private val dropped = mutableListOf<Pair<String, Int>>()
    private var rows by mutableStateOf((0 until 40).map { "r$it" })

    /** Rows of 50 dp in a list of 300 dp, over which a heading stands that takes no part. */
    private fun list(follow: Boolean) = compose.setContent {
        SonusTheme {
            val state = rememberLazyListState()
            reorder = rememberReorder(state, rows) { it }
            LazyColumn(Modifier.size(300.dp, 300.dp), state) {
                item("heading") { Box(Modifier.height(50.dp)) }
                items(reorder.shown, key = { it }) { r ->
                    Row(reorder.row(r, this).fillMaxWidth().height(50.dp)) {
                        Text(r)
                        Box(Modifier.testTag("grip-$r")) {
                            Grip(reorder, r, r, Color.Black, up = false, down = true) { row, to ->
                                dropped += row to to
                                if (follow) rows = rows.toMutableList().apply { add(to, removeAt(indexOf(row))) }
                            }
                        }
                    }
                }
            }
        }
    }

    private fun drag(row: String, rowsDown: Float) = compose.onNodeWithTag("grip-$row").performTouchInput {
        val step = (rowsDown * 50.dp.toPx()) / 20
        down(center)
        moveBy(Offset(0f, if (step > 0) viewConfiguration.touchSlop else -viewConfiguration.touchSlop))
        repeat(20) { moveBy(Offset(0f, step), delayMillis = 16) }
        up()
    }

    @Test
    fun aRowGoesWhereItIsDragged() {
        list(follow = true)
        drag("r0", 2f)
        compose.waitForIdle()
        assertThat(dropped).containsExactly("r0" to 2)
        assertThat(rows.take(4)).containsExactly("r1", "r2", "r0", "r3").inOrder()
        assertThat(reorder.shown).isEqualTo(rows)
        drag("r2", -1f)
        compose.waitForIdle()
        assertThat(rows.take(4)).containsExactly("r2", "r1", "r0", "r3").inOrder()
    }

    @Test
    fun aRowThatHardlyMovedStaysWhereItIs() {
        list(follow = true)
        drag("r1", 0.3f)
        compose.waitForIdle()
        assertThat(dropped).isEmpty()
        assertThat(reorder.shown).isEqualTo(rows)
    }

    @Test
    fun aMoveNobodyMakesIsTakenBack() {
        list(follow = false) // refused by the server, say
        drag("r0", 2f)
        compose.waitForIdle()
        assertThat(dropped).containsExactly("r0" to 2)
        assertThat(reorder.shown.take(3)).containsExactly("r1", "r2", "r0").inOrder() // not back and forth meanwhile
        compose.mainClock.advanceTimeBy(Reorder.LEFT_MS + 100)
        compose.waitForIdle()
        assertThat(reorder.shown).isEqualTo(rows)
    }

    @Test
    fun theGripOffersTheSameWithoutDragging() {
        list(follow = true)
        val node = compose.onNodeWithContentDescription("拖动“r3”换位置").fetchSemanticsNode()
        val actions = node.config[SemanticsActions.CustomActions]
        assertThat(actions.map { it.label }).containsExactly("下移") // there is nowhere up
        compose.runOnUiThread { actions.single().action() }
        assertThat(dropped).containsExactly("r3" to 4)
        assertThat(rows.take(5)).containsExactly("r0", "r1", "r2", "r4", "r3").inOrder()
    }

    @Test
    fun twoStepsRightAfterOneAnotherAreTwoPlaces() {
        list(follow = false) // the server is still being asked
        val action = compose.onNodeWithContentDescription("拖动“r3”换位置").fetchSemanticsNode().config[SemanticsActions.CustomActions].single()
        compose.runOnUiThread { repeat(2) { action.action() } }
        compose.waitForIdle()
        assertThat(dropped).containsExactly("r3" to 4, "r3" to 5).inOrder()
        assertThat(reorder.shown.take(6)).containsExactly("r0", "r1", "r2", "r4", "r5", "r3").inOrder()
        compose.mainClock.advanceTimeBy(Reorder.LEFT_MS + 100)
        compose.waitForIdle()
        assertThat(reorder.shown).isEqualTo(rows) // refused
    }

    @Test
    fun aMenuShowsWhatItIsGivenAndSaysWhatWasPicked() {
        var open by mutableStateOf(true)
        var picked: MenuItem? = null
        compose.setContent { SonusTheme { ActionMenu(Menus.album, open, { open = false }) { picked = it } } }
        for (item in Menus.album.flatten()) compose.onNodeWithText(item.text).assertExists()
        compose.onNodeWithTag("menu-PlayNext").performClick()
        compose.waitForIdle()
        assertThat(picked).isEqualTo(MenuItem.PlayNext)
        assertThat(open).isFalse()
    }

    @Test
    fun aButtonThatIsOnOrOffSaysSo() {
        compose.setContent {
            SonusTheme {
                var on by remember { mutableStateOf(false) }
                RoundButton("shuffle", "随机", { on = !on }, checked = on, state = if (on) "随机（按歌曲）" else null)
            }
        }
        fun says(state: String, toggle: ToggleableState) = SemanticsMatcher("says $state") {
            it.config.getOrNull(SemanticsProperties.StateDescription) == state && it.config.getOrNull(SemanticsProperties.ToggleableState) == toggle
        }
        compose.onNodeWithContentDescription("随机").assert(says("关", ToggleableState.Off))
        compose.onNodeWithContentDescription("随机").performClick()
        compose.onNodeWithContentDescription("随机").assert(says("随机（按歌曲）", ToggleableState.On))
    }

    @Test
    fun signingOutAsksFirst() {
        var out = 0
        compose.setContent { SonusTheme { SignOutButton({ out++ }) } }
        compose.onNodeWithText("退出登录").performClick()
        compose.onNodeWithText("退出登录？").assertIsDisplayed()
        assertThat(out).isEqualTo(0)
        compose.onNodeWithText("取消").performClick()
        compose.waitForIdle()
        assertThat(out).isEqualTo(0)
        compose.onNodeWithText("退出登录").performClick()
        compose.onNodeWithTag("confirm").performClick()
        compose.waitForIdle()
        assertThat(out).isEqualTo(1)
    }
}
