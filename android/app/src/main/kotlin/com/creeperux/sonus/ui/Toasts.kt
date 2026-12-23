package com.creeperux.sonus.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.creeperux.sonus.session.Toast
import com.creeperux.sonus.ui.components.RoundButton
import com.creeperux.sonus.ui.icons.KitIcon
import com.creeperux.sonus.ui.theme.Sonus
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull

/**
 * What the app says at the edge of the screen (rule W5 of docs/experience/README.md): at most three messages at once, each
 * for 5 seconds, 12 with a button; one about a song that stopped on an error stays until something plays again. An error
 * looks like one.
 */
class Toasts {
    class Shown internal constructor(val toast: Toast) {
        internal val gone = CompletableDeferred<Boolean>()

        /** Its button was pressed (the action is run by whoever shows it), or it was closed. */
        fun act() = gone.complete(true)
        fun close() = gone.complete(false)
    }

    private val list = mutableStateListOf<Shown>()

    /** The newest last. */
    val shown: List<Shown> get() = list

    /** Shows [t] until its time is over, or it is closed, or acted on (true). [lasts]: the time it gets, given what the
     *  rule says (someone may need longer to read it). */
    suspend fun show(t: Toast, lasts: (Long) -> Long = { it }): Boolean {
        list.filter { it.toast.text == t.text }.forEach(::drop) // the same again is not two
        val s = Shown(t)
        list += s
        // too many: the oldest goes, one that waits to be seen to only when all do
        if (list.size > MOST) drop(list.firstOrNull { !it.toast.untilPlaying } ?: list.first())
        try {
            if (t.untilPlaying) return s.gone.await()
            return withTimeoutOrNull(lasts(if (t.actionLabel != null) WITH_BUTTON_MS else PLAIN_MS)) { s.gone.await() } ?: false
        } finally {
            list -= s
        }
    }

    private fun drop(s: Shown) {
        list -= s
        s.close()
    }

    /** Something plays again: what was said of the song that had stopped is over. */
    fun playing() = list.filter { it.toast.untilPlaying }.forEach(Shown::close)

    companion object {
        const val MOST = 3
        const val PLAIN_MS = 5_000L
        const val WITH_BUTTON_MS = 12_000L
    }
}

@Composable
fun ToastHost(toasts: Toasts, modifier: Modifier = Modifier) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        for (s in toasts.shown) key(s) { ToastCard(s) }
    }
}

@Composable
private fun ToastCard(s: Toasts.Shown) {
    val c = Sonus.colors
    val t = s.toast
    val fg = if (c.isDark) c.text else Color(0xFFF4F1EB)
    val bad = if (c.isDark) c.bad else Color(0xFFC1877C) // on the toast's own dark, in either theme
    val shape = RoundedCornerShape(7.dp)
    val visible = remember { MutableTransitionState(false).apply { targetState = true } }
    AnimatedVisibility(visible, enter = fadeIn(tween(Motion.ENTER)) + expandVertically(tween(Motion.CONTROL, easing = Motion.EaseOut))) {
        Row(
            Modifier
                .shadow(8.dp, shape).clip(shape).background(c.toast)
                .then(if (t.isError) Modifier.border(1.dp, bad, shape) else Modifier)
                .heightIn(min = 48.dp)
                .padding(start = 14.dp, end = 6.dp)
                .semantics { liveRegion = if (t.isError) LiveRegionMode.Assertive else LiveRegionMode.Polite }
                .testTag(if (t.isError) "toast-error" else "toast"),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (t.isError) {
                KitIcon("error", size = 16.dp, tint = bad)
                Spacer(Modifier.width(10.dp))
            }
            Text(t.text, style = Sonus.type.bodySmall, color = fg, modifier = Modifier.weight(1f, fill = false).padding(vertical = 12.dp))
            Spacer(Modifier.width(8.dp))
            t.actionLabel?.let { label ->
                TextButton(s::act) { Text(label, style = Sonus.type.bodySmall.copy(fontWeight = FontWeight.Bold), color = c.accent) }
            }
            if (t.untilPlaying) RoundButton("close", "关闭", s::close, size = 44.dp, iconSize = 12.dp, tint = fg.copy(alpha = 0.7f))
        }
    }
}
