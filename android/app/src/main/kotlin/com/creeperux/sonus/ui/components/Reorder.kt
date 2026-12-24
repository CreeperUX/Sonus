package com.creeperux.sonus.ui.components

import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import com.creeperux.sonus.ui.LocalMotion
import com.creeperux.sonus.ui.icons.KitIcon
import com.creeperux.sonus.ui.rememberHaptics
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive

/**
 * Rows of a LazyColumn that are dragged to another place by their grip (rules Q2 and L5): the queue's, a playlist's. The
 * dragged row follows the finger, the others make room, and near the edges the list scrolls. The list shows [shown], each
 * row under its key and with [row]; its grip is [Grip]. When the row is let go its new place is told, and [shown] stays as
 * it was left until the list itself changes (or, should nobody move it, for [LEFT_MS]).
 */
@Stable
class Reorder<T : Any>(private val list: LazyListState, items: List<T>, private val key: (T) -> Any, private val edge: Float, internal val leftMs: Long = LEFT_MS) {
    /** The rows in the order they are drawn in: as the finger has them now. */
    var shown by mutableStateOf(items)
        private set
    private var base = items

    /** The row under the finger. */
    var dragged by mutableStateOf<Any?>(null)
        private set
    internal var left by mutableStateOf(false) // let go, and what it moved has not changed yet
    private var top by mutableFloatStateOf(0f) // where the finger has the row's upper edge, in the list

    /** The list changed (or is as it was, after all). */
    internal fun reset(items: List<T>) {
        base = items
        shown = items
        dragged = null
        left = false
    }

    /** As the list itself has them: what was moved has been done (the list changed), or not. */
    fun undo() = reset(base)

    private fun place(k: Any?) = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == k }

    internal fun take(item: T): Boolean {
        val at = place(key(item)) ?: return false
        left = false
        dragged = at.key
        top = at.offset.toFloat()
        return true
    }

    internal fun drag(by: Float) {
        top += by
        settle()
    }

    /** The row goes where its middle is over another one. */
    private fun settle() {
        val me = place(dragged) ?: return
        val middle = top + me.size / 2f
        val over = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key != me.key && middle >= it.offset && middle < it.offset + it.size } ?: return
        val to = shown.indexOfFirst { key(it) == over.key }
        val from = shown.indexOfFirst { key(it) == me.key }
        if (to < 0 || from < 0) return
        // past the middle of the other, or a row taller than this one would swap to and fro
        if (if (to > from) middle < over.offset + over.size / 2f else middle > over.offset + over.size / 2f) return
        // the list keeps its place by its first row's key: when that one moves, it is told to stay
        if (me.index == list.firstVisibleItemIndex || over.index == list.firstVisibleItemIndex) list.requestScrollToItem(list.firstVisibleItemIndex, list.firstVisibleItemScrollOffset)
        shown = shown.toMutableList().apply { add(to, removeAt(from)) }
    }

    /** Lets go: the row and its place, when that is another one. */
    internal fun drop(): Pair<T, Int>? {
        val k = dragged ?: return null
        dragged = null
        val to = shown.indexOfFirst { key(it) == k }
        if (to < 0 || base.indexOfFirst { key(it) == k } == to) return null
        left = true
        return shown[to] to to
    }

    /** Moves a row [by] places without a finger: the row and its new place. It is seen there at once, as one that was let go, so
     *  that the next step begins there. */
    internal fun step(item: T, by: Int): Pair<T, Int>? {
        val from = shown.indexOfFirst { key(it) == key(item) }
        val to = from + by
        if (from < 0 || to < 0) return null
        if (to < shown.size) {
            shown = shown.toMutableList().apply { add(to, removeAt(from)) }
            left = true
        }
        return item to to // (past the last row that is shown: the list goes on)
    }

    internal suspend fun scrollAtEdges() {
        while (dragged != null && kotlin.coroutines.coroutineContext.isActive) {
            withFrameNanos {}
            val me = place(dragged) ?: continue
            val info = list.layoutInfo
            val over = when {
                top < info.viewportStartOffset + edge -> top - info.viewportStartOffset - edge
                top + me.size > info.viewportEndOffset - edge -> top + me.size - info.viewportEndOffset + edge
                else -> continue
            }
            if (list.scrollBy((over / edge).coerceIn(-1f, 1f) * edge / 6) != 0f) settle()
        }
    }

    /** What a row wears: the dragged one is where the finger has it, above the others, which move out of its way. */
    @Composable
    fun row(item: T, scope: LazyItemScope): Modifier {
        val k = key(item)
        if (dragged == k) return Modifier.zIndex(1f).graphicsLayer { translationY = place(k)?.let { top - it.offset } ?: 0f }
        return if (dragged != null && LocalMotion.current) with(scope) { Modifier.animateItem(fadeInSpec = null, fadeOutSpec = null) } else Modifier
    }

    companion object {
        const val LEFT_MS = 3_000L
    }
}

/** [leftMs]: how long a row that was let go stays where it was left, for the list to change (see [Reorder.undo]). */
@Composable
fun <T : Any> rememberReorder(list: LazyListState, items: List<T>, leftMs: Long = Reorder.LEFT_MS, key: (T) -> Any): Reorder<T> {
    val edge = with(LocalDensity.current) { 56.dp.toPx() }
    val state = remember(list) { Reorder(list, items, key, edge, leftMs) }
    remember(items) { state.reset(items) } // at once: a row that is gone is not drawn once more
    LaunchedEffect(state.dragged != null) { state.scrollAtEdges() }
    LaunchedEffect(state.left) {
        if (!state.left) return@LaunchedEffect
        delay(state.leftMs)
        state.undo() // it was refused, or changed nothing
    }
    return state
}

/**
 * The grip of a row: dragged, the row goes with it. For who does not drag, it offers 上移 and 下移 to the screen reader, if
 * there is a place [up] or [down] from here. [name]: the song's. [onDrop]: the row, and its place among the rows with it moved
 * there.
 */
@Composable
fun <T : Any> Grip(state: Reorder<T>, item: T, name: String, tint: Color, up: Boolean, down: Boolean, onDrop: (T, Int) -> Unit) {
    val haptics = rememberHaptics()
    val now by rememberUpdatedState(item)
    val dropped by rememberUpdatedState(onDrop)
    fun action(label: String, by: Int) = CustomAccessibilityAction(label) {
        state.step(now, by)?.let { (row, to) -> dropped(row, to) }
        true
    }
    Box(
        Modifier.size(44.dp)
            .pointerInput(state) {
                detectVerticalDragGestures(
                    onDragStart = { if (state.take(now)) haptics.dragStart() },
                    onVerticalDrag = { change, by ->
                        change.consume()
                        if (state.dragged != null) state.drag(by)
                    },
                    onDragEnd = {
                        haptics.dragEnd()
                        state.drop()?.let { (row, to) -> dropped(row, to) }
                    },
                    onDragCancel = { state.undo() },
                )
            }
            .semantics(mergeDescendants = true) { // (a stop of its own for the screen reader, not a part of the row)
                contentDescription = "拖动“$name”换位置"
                customActions = listOfNotNull(action("上移", -1).takeIf { up }, action("下移", 1).takeIf { down })
            }
            .testTag("grip"),
        contentAlignment = Alignment.Center,
    ) { KitIcon("grip", size = 14.dp, tint = tint) }
}
