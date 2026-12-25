package com.creeperux.sonus.core

import com.creeperux.sonus.core.connect.SessionHeard
import com.google.common.truth.Truth.assertThat
import org.junit.Test

/** How long songs were really heard, and which play it belongs to (docs/protocol/connect.md, Plays; rule T10). */
class HeardTests {
    /** A player whose clock the test turns: [play] sounds that long, looked at four times a second. */
    private class Desk {
        var t = 0L
        var at = 0L
        val heard = Heard("run", clock = { t }, now = { NOON + t })

        fun play(seconds: Int) {
            heard.sample(at)
            repeat(seconds * 4) {
                t += 250
                at += 250
                heard.sample(at)
            }
        }

        fun stall(seconds: Int) = repeat(seconds * 4) {
            t += 250
            heard.sample(at)
        }

        fun jump(to: Long) {
            heard.sample(at)
            heard.cut()
            at = to
        }

        fun pause(seconds: Int) {
            heard.cut()
            t += seconds * 1000L
        }

        val ms: Long get() = heard.current!!.ms
        fun told() = heard.untold().map { heard.saying(it)!! }
    }

    private companion object {
        const val NOON = 1_800_000_000_000
    }

    @Test
    fun halfTheSongOrFourMinutes() {
        assertThat(Scrobbling.enough(99_999, 200_000)).isFalse()
        assertThat(Scrobbling.enough(100_000, 200_000)).isTrue()
        assertThat(Scrobbling.enough(239_999, 3_600_000)).isFalse()
        assertThat(Scrobbling.enough(240_000, 3_600_000)).isTrue()
        assertThat(Scrobbling.enough(239_999, 0)).isFalse() // a length nobody knows
        assertThat(Scrobbling.enough(240_000, 0)).isTrue()
    }

    @Test
    fun whatSoundsAddsUpJumpsPausesAndWaitingDoNot() {
        val d = Desk()
        d.heard.begin("a")
        d.play(10)
        assertThat(d.ms).isEqualTo(10_000)
        d.jump(150_000)
        d.play(5)
        assertThat(d.ms).isEqualTo(15_000)
        d.stall(60)
        assertThat(d.ms).isEqualTo(15_000)
        d.pause(600)
        d.jump(200_000) // while it is paused
        d.pause(600)
        d.play(5)
        assertThat(d.ms).isEqualTo(20_000)
        d.jump(0)
        d.play(5) // heard again is heard
        assertThat(d.ms).isEqualTo(25_000)
    }

    @Test
    fun aJumpNobodySaidIsNoMoreThanTheTimeThatWentBy() {
        val d = Desk()
        d.heard.begin("a")
        d.play(1)
        d.at += 100_000
        d.play(0)
        d.play(1)
        assertThat(d.ms).isAtMost(2_200)
    }

    @Test
    fun aLateLookHearsAsMuch() {
        val d = Desk()
        d.heard.begin("a")
        d.heard.sample(0)
        repeat(3) {
            d.t += 60_000
            d.at += 60_000
            d.heard.sample(d.at)
        }
        assertThat(d.ms).isEqualTo(180_000)
    }

    @Test
    fun aPlayBeganWhenItWasFirstHeard() {
        val d = Desk()
        d.heard.begin("a")
        assertThat(d.heard.current!!.startedAt).isNull()
        d.stall(30)
        d.play(10)
        assertThat(d.heard.current!!.startedAt).isEqualTo(NOON + 30_000)
    }

    @Test
    fun withoutANumberEachStartIsAPlayOfItsOwnAndNothingIsToldTheServer() {
        val d = Desk()
        d.heard.begin("a")
        d.play(10)
        d.heard.begin("a")
        assertThat(d.ms).isEqualTo(0)
        d.play(1)
        assertThat(d.heard.untold()).isEmpty()
        assertThat(d.heard.saying(d.heard.current!!)).isNull()
    }

    @Test
    fun aPlayOfTheSessionGoesOnWhereItWas() {
        val d = Desk()
        d.heard.follow("a", 7)
        d.play(10)
        d.heard.follow("a", 7) // the session changed in something else
        d.play(5)
        assertThat(d.ms).isEqualTo(15_000)
        d.heard.leave() // another device plays
        d.play(20)
        d.jump(40_000)
        d.heard.follow("a", 7) // and it is back
        d.play(5)
        assertThat(d.ms).isEqualTo(20_000)
        d.heard.follow("a", 8) // the same song once more is another play
        assertThat(d.ms).isEqualTo(0)
    }

    @Test
    fun theServerIsToldTotalsOfEveryPlayUntilItHasThem() {
        val d = Desk()
        d.heard.follow("a", 1)
        d.play(10)
        d.heard.follow("b", 2)
        d.play(4)
        assertThat(d.told()).containsExactly(SessionHeard(1, "a", 10_000, "run"), SessionHeard(2, "b", 4_000, "run")).inOrder()
        d.heard.untold().first().let { d.heard.told(it, d.heard.saying(it)!!) }
        d.play(1)
        assertThat(d.told()).containsExactly(SessionHeard(2, "b", 5_000, "run"))
    }

    @Test
    fun aSongThePlayerWentOnToWaitsForItsNumber() {
        val d = Desk()
        d.heard.follow("a", 4)
        d.play(10)
        d.jump(0)
        d.heard.goOn("b")
        d.play(30)
        assertThat(d.heard.current!!.waits).isTrue()
        assertThat(d.told().map { it.play }).containsExactly(4L) // no number that no session gave
        assertThat(d.heard.follow("a", 4)).isEmpty() // something else changed: the session is still at the song before
        assertThat(d.heard.current!!.number).isNull()
        assertThat(d.heard.follow("b", 5)).isEmpty()
        d.play(1)
        assertThat(d.told().last()).isEqualTo(SessionHeard(5, "b", 31_000, "run"))
    }

    @Test
    fun whenTheSessionWentElsewhereThisDeviceCountsWhatWaited() {
        val d = Desk()
        d.heard.follow("a", 4)
        d.play(10)
        d.jump(0)
        d.heard.goOn("b")
        d.play(30)
        val b = d.heard.current!!
        assertThat(d.heard.follow("x", 9)).containsExactly(b)
        assertThat(d.heard.current!!.trackId).isEqualTo("x")
        assertThat(d.told().map { it.play }).containsExactly(4L)

        d.heard.goOn("c")
        d.play(1)
        val c = d.heard.current!!
        assertThat(d.heard.leave()).containsExactly(c) // another device plays now
        assertThat(d.heard.leave()).isEmpty()
        assertThat(d.heard.current).isNull()
    }

    @Test
    fun aServerThatNoLongerCountsLeavesTheSongThatIsOnToThisDevice() {
        val d = Desk()
        d.heard.follow("a", 4)
        d.heard.goOn("b")
        d.play(3)
        val b = d.heard.current!!
        assertThat(d.heard.settle()).isEmpty()
        assertThat(d.heard.current).isSameInstanceAs(b)
        assertThat(b.waits).isFalse()
        assertThat(b.number).isNull()
    }

    @Test
    fun noMorePlaysAreKeptThanTheServerTakesSomethingFor() {
        val d = Desk()
        for (i in 1L..9L) {
            d.heard.follow("t$i", i)
            d.play(2)
        }
        assertThat(d.told().map { it.play }).containsExactly(5L, 6L, 7L, 8L, 9L).inOrder()
    }

    @Test
    fun eachStartOfTheClientHasAnotherName() {
        assertThat(Heard().run).isNotEqualTo(Heard().run)
    }
}
