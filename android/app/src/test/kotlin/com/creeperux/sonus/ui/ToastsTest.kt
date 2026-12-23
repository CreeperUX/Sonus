package com.creeperux.sonus.ui

import com.creeperux.sonus.session.Toast
import com.google.common.truth.Truth.assertThat
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Test

/** What the app says, and for how long (rule W5). */
@OptIn(ExperimentalCoroutinesApi::class)
class ToastsTest {
    private val Toasts.said get() = shown.map { it.toast.text }

    @Test
    fun fiveSecondsTwelveWithAButton() = runTest {
        val toasts = Toasts()
        val plain = async { toasts.show(Toast("a")) }
        val button = async { toasts.show(Toast("b", actionLabel = "撤销")) }
        advanceTimeBy(4_999); runCurrent()
        assertThat(toasts.said).containsExactly("a", "b").inOrder()
        advanceTimeBy(2); runCurrent()
        assertThat(toasts.said).containsExactly("b")
        advanceTimeBy(7_000); runCurrent()
        assertThat(toasts.said).isEmpty()
        assertThat(plain.await()).isFalse()
        assertThat(button.await()).isFalse()
    }

    @Test
    fun aSongThatStoppedStaysUntilSomethingPlays() = runTest {
        val toasts = Toasts()
        val lost = async { toasts.show(Toast("lost", isError = true, actionLabel = "重试", untilPlaying = true)) }
        advanceTimeBy(3_600_000); runCurrent()
        assertThat(toasts.said).containsExactly("lost")
        toasts.playing(); runCurrent()
        assertThat(toasts.said).isEmpty()
        assertThat(lost.await()).isFalse()
    }

    @Test
    fun atMostThreeTheOldestGoesTheOneThatWaitsToBeSeenToStays() = runTest {
        val toasts = Toasts()
        async { toasts.show(Toast("lost", untilPlaying = true)) }
        for (t in listOf("1", "2", "3")) async { toasts.show(Toast(t)) }
        runCurrent()
        assertThat(toasts.said).containsExactly("lost", "2", "3").inOrder()
        async { toasts.show(Toast("3")) } // the same again is one, newer
        runCurrent()
        assertThat(toasts.said).containsExactly("lost", "2", "3").inOrder()
        toasts.playing()
        advanceTimeBy(6_000)
    }

    @Test
    fun itsButtonSaysSo() = runTest {
        val toasts = Toasts()
        val undo = async { toasts.show(Toast("removed", actionLabel = "撤销")) }
        runCurrent()
        toasts.shown.single().act()
        assertThat(undo.await()).isTrue()
        assertThat(toasts.said).isEmpty()
    }
}
