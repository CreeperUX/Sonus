package com.creeperux.sonus.core

import com.google.common.truth.Truth.assertThat
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.currentTime
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Test
import java.io.IOException

/** Likes and plays from the user's other devices (docs/protocol/connect.md, Marks): when a client asks, and what of an
 *  answer it leaves alone. */
@OptIn(ExperimentalCoroutinesApi::class)
class MarksTests {
    /** A server that answers when the test says so. */
    private class World(scope: TestScope) {
        val asked = mutableListOf<String?>()
        val used = mutableListOf<List<String>>()
        private val answers = ArrayDeque<CompletableDeferred<SonusMarks>>()
        val watch = MarksWatch(
            scope.backgroundScope, clock = { scope.currentTime },
            ask = { since -> asked += since; CompletableDeferred<SonusMarks>().also { answers += it }.await() },
            use = { a, skip -> used += a.songs.map { it.id }.filterNot(skip) },
        )

        fun answer(vararg songs: String, next: String? = "n${asked.size}") =
            answers.removeFirst().complete(SonusMarks(next, songs.map { SongMarks(it, true, 1, 0, null) }))

        fun fail() = answers.removeFirst().completeExceptionally(IOException("offline"))
    }

    @Test
    fun asksFromTheTimeTheLibraryWasReadThenFromWhatEachAnswerSays() = runTest {
        val w = World(this)
        w.watch.from(1_800_000_000_000)
        w.watch.want(); runCurrent()
        w.answer("a", next = "5.1"); runCurrent()
        w.watch.from(9) // a later welcome changes nothing
        advanceTimeBy(2_001)
        w.watch.want(); runCurrent()
        assertThat(w.asked).containsExactly("1800000000000", "5.1").inOrder()
    }

    @Test
    fun oneQuestionAtATimeNotMoreThanOneInTwoSecondsAndOnceMoreWhenToldMeanwhile() = runTest {
        val w = World(this)
        repeat(3) { w.watch.want() }
        runCurrent()
        w.watch.want()
        assertThat(w.asked).hasSize(1)
        w.answer(); runCurrent()
        assertThat(w.asked).hasSize(1) // not yet
        advanceTimeBy(1_999); runCurrent()
        assertThat(w.asked).hasSize(1)
        advanceTimeBy(1); runCurrent()
        assertThat(w.asked).hasSize(2)
        w.answer(); advanceTimeBy(10_000); runCurrent()
        assertThat(w.asked).hasSize(2) // and that was all
    }

    @Test
    fun anAnswerThatDidNotComeChangesNothing() = runTest {
        val w = World(this)
        w.watch.from(7)
        w.watch.want(); runCurrent()
        w.fail(); runCurrent()
        advanceTimeBy(2_001)
        w.watch.want(); runCurrent()
        assertThat(w.asked).containsExactly("7", "7")
    }

    @Test
    fun whatTheUserChangesMeanwhileIsNewerThanTheAnswerAndIsAskedForAgain() = runTest {
        val w = World(this)
        val done = CompletableDeferred<Unit>()
        w.watch.want(); runCurrent()
        val own = async { w.watch.own("mine") { done.await() } }
        runCurrent()
        w.answer("mine", "other"); runCurrent()
        assertThat(w.used).containsExactly(listOf("other"))
        advanceTimeBy(5_000); runCurrent()
        assertThat(w.asked).hasSize(1) // the change is still under way
        done.complete(Unit)
        own.await(); runCurrent()
        assertThat(w.asked).hasSize(2)
        w.answer("mine"); runCurrent()
        assertThat(w.used.last()).containsExactly("mine")
    }

    @Test
    fun aChangeThatEndedBeforeTheAnswerCameIsNewerTooAlsoOneThatFailed() = runTest {
        val w = World(this)
        w.watch.want(); runCurrent()
        assertThat(runCatching { w.watch.own("mine") { throw IOException("refused") } }.isFailure).isTrue()
        w.answer("mine"); runCurrent()
        assertThat(w.used).containsExactly(emptyList<String>())
        advanceTimeBy(2_001); runCurrent()
        assertThat(w.asked).hasSize(2)
        w.answer("mine"); runCurrent()
        assertThat(w.used.last()).containsExactly("mine")
    }

    @Test
    fun aChangeNothingWasLeftOutForAsksNothing() = runTest {
        val w = World(this)
        w.watch.own("mine") {}
        advanceTimeBy(10_000); runCurrent()
        assertThat(w.asked).isEmpty()
    }
}
