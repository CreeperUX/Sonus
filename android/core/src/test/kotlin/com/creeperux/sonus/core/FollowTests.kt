package com.creeperux.sonus.core

import com.creeperux.sonus.core.connect.Follow
import com.creeperux.sonus.core.connect.OwnWords
import com.creeperux.sonus.core.connect.Follow.Alone
import com.creeperux.sonus.core.connect.Follow.Back
import com.creeperux.sonus.core.connect.PlaybackSession
import com.creeperux.sonus.core.connect.PlayerNow
import com.creeperux.sonus.core.connect.PlayerNow.State
import com.creeperux.sonus.core.connect.SessionCurrent
import com.creeperux.sonus.core.connect.SessionDeviceRef
import com.google.common.truth.Truth.assertThat
import org.junit.Test

/** What the active device's player does to match the session (docs/protocol/connect.md). */
class FollowTests {
    private fun session(track: String?, key: String = "c0:$track", play: Long = 5, playing: Boolean = true, rev: Long = 10) =
        PlaybackSession(rev = rev, activeDevice = "me", current = track?.let { SessionCurrent(key, it, false) }, playing = playing, durationMs = 200_000, play = play)

    private val sounding = PlayerNow(State.Ready, "c0:a", positionMs = 30_000, playing = true)

    @Test
    fun anotherEntryIsLoadedWhereTheSessionIs() {
        assertThat(Follow.of(session("b"), sounding, 7_000)).isEqualTo(Follow.Load("c0:b", "b", 7_000, true))
        assertThat(Follow.of(session("b", playing = false), sounding, 0)).isEqualTo(Follow.Load("c0:b", "b", 0, false))
        assertThat(Follow.of(session(null), sounding, 0)).isEqualTo(Follow.Stop)
    }

    @Test
    fun theSameEntryIsPutRightWhereItDiffers() {
        assertThat(Follow.of(session("a"), sounding, 31_000)).isEqualTo(Follow.Keep(null, null))
        assertThat(Follow.of(session("a"), sounding, 60_000)).isEqualTo(Follow.Keep(60_000, null))
        assertThat(Follow.of(session("a", playing = false), sounding, 30_000)).isEqualTo(Follow.Keep(null, false))
        assertThat(Follow.of(session("a"), sounding.copy(playing = false), 30_000)).isEqualTo(Follow.Keep(null, true))
        // while it loads the session's position runs ahead of it: no reason to jump
        assertThat(Follow.of(session("a"), sounding.copy(state = State.Loading), 60_000)).isEqualTo(Follow.Keep(null, null))
        // but somebody who seeks means it, also then
        assertThat(Follow.of(session("a"), sounding.copy(state = State.Loading), 60_000, jumped = true)).isEqualTo(Follow.Keep(60_000, null))
    }

    @Test
    fun aSeekIsToldFromASessionThatJustGoesOn() {
        val before = session("a").copy(positionMs = 10_000, at = 1_000)
        assertThat(Follow.jumped(before, before.copy(rev = 11, positionMs = 14_800, at = 6_000), 7_000)).isFalse() // a report: it is a little behind
        assertThat(Follow.jumped(before, before.copy(rev = 11, positionMs = 60_000, at = 6_000), 7_000)).isTrue()
        assertThat(Follow.jumped(before, session("a", play = 6).copy(positionMs = 0, at = 7_000), 7_000)).isTrue() // begun again
        assertThat(Follow.jumped(before, session("b", play = 6).copy(positionMs = 0, at = 7_000), 7_000)).isFalse() // (another song is loaded)
        assertThat(Follow.jumped(null, before, 7_000)).isFalse()
    }

    @Test
    fun theSongThePlayerWentOnToIsNotLoadedAgain() {
        val gone = sounding.copy(positionMs = 400, goneOnTo = "b", overPlay = 5)
        assertThat(Follow.of(session("a"), gone, 199_000)).isEqualTo(Follow.Wait) // the session has not heard of the end
        assertThat(Follow.of(session("b", "c1:b", play = 6), gone, 0)).isEqualTo(Follow.Arrived("c1:b"))
        // offline for a while: it is far into the song, and the session at its start does not take it back there
        assertThat(Follow.of(session("b", "c1:b", play = 6), gone.copy(positionMs = 90_000), 0)).isEqualTo(Follow.Arrived("c1:b"))
        // the queue changed meanwhile: what the session says
        assertThat(Follow.of(session("x", "c1:x", play = 6), gone, 0)).isEqualTo(Follow.Load("c1:x", "x", 0, true))
        // repeat one was switched on meanwhile: the same entry begins again
        assertThat(Follow.of(session("a", play = 6), gone, 0)).isEqualTo(Follow.Load("c0:a", "a", 0, true))
    }

    @Test
    fun aSongThatEndedHereIsPlayedAgainOnlyWhenItBeginsAgain() {
        val ended = PlayerNow(State.Ended, "c0:a", 200_000, playing = true, overPlay = 5)
        // whatever the position the session believes in (it does not know that the song came to its end)
        assertThat(Follow.of(session("a"), ended, 120_000)).isEqualTo(Follow.Wait)
        assertThat(Follow.of(session("a", play = 6), ended, 0)).isEqualTo(Follow.Load("c0:a", "a", 0, true)) // repeat one
        // the end of the queue: the last song waits, and is played again when somebody presses play
        assertThat(Follow.of(session("a", play = 6, playing = false), ended, 0)).isEqualTo(Follow.Rest(0))
    }

    @Test
    fun aServerWithoutNumbersIsUnderstoodByThePosition() {
        val ended = PlayerNow(State.Ended, "c0:a", 200_000, playing = true, overPlay = 0)
        assertThat(Follow.of(session("a", play = 0), ended, 199_000)).isEqualTo(Follow.Wait)
        assertThat(Follow.of(session("a", play = 0), ended, 0)).isEqualTo(Follow.Load("c0:a", "a", 0, true))
        val gone = sounding.copy(goneOnTo = "b", overPlay = 0)
        assertThat(Follow.of(session("a", play = 0), gone, 199_000)).isEqualTo(Follow.Wait)
    }

    @Test
    fun aSongThatFailedIsTriedAgainOnlyWhenSomebodyPressesPlay() {
        val failed = PlayerNow(State.Failed, "c0:a", 0, playing = true, overPlay = 5)
        assertThat(Follow.of(session("a"), failed, 1_000)).isEqualTo(Follow.Wait) // reported: the session moves on
        assertThat(Follow.of(session("a", play = 6, playing = false), failed, 0)).isEqualTo(Follow.Rest(0)) // nothing else to play
        assertThat(Follow.of(session("a", play = 6), failed, 0)).isEqualTo(Follow.Load("c0:a", "a", 0, true))
        // one that failed while the session was paused was not reported
        val quiet = PlayerNow(State.Failed, "c0:a", 0, rested = true)
        assertThat(Follow.of(session("a", playing = false), quiet, 0)).isEqualTo(Follow.Rest(0))
        assertThat(Follow.of(session("a"), quiet, 0)).isEqualTo(Follow.Load("c0:a", "a", 0, true))
    }

    @Test
    fun aLostServerLeavesTheSongWhereItIsUntilPlayIsPressed() {
        val lost = PlayerNow(State.Lost, "c0:a", 30_000)
        assertThat(Follow.of(session("a"), lost, 31_000)).isEqualTo(Follow.Wait) // the session has not heard "paused" yet
        assertThat(Follow.of(session("a", playing = false), lost, 30_000)).isEqualTo(Follow.Rest(30_000))
        assertThat(Follow.of(session("a", playing = false), lost, 90_000)).isEqualTo(Follow.Rest(90_000)) // sought meanwhile
        assertThat(Follow.of(session("a"), lost.copy(rested = true), 90_000)).isEqualTo(Follow.Load("c0:a", "a", 90_000, true))
    }

    @Test
    fun aCallIsNoReasonToJump() {
        val waits = sounding.copy(suppressed = true) // the session has run on meanwhile
        assertThat(Follow.of(session("a"), waits, 90_000)).isEqualTo(Follow.Keep(null, null))
        assertThat(Follow.of(session("a"), waits, 90_000, jumped = true)).isEqualTo(Follow.Keep(90_000, null)) // somebody sought
    }

    @Test
    fun aWordIsWaitedForUntilASessionShowsItOrOneAfterIt() {
        val words = OwnWords()
        val start = Follow.Said("c0:a", true, 0)
        val place = Follow.Said("c0:a", null, 80_000)
        words.say(start)
        words.say(place)
        words.hear(session("a").copy(positionMs = 0, at = 1_000))
        assertThat(words.awaits(start)).isFalse()
        assertThat(words.awaits(place)).isTrue() // (a session after the place that is at the start again: somebody began the song anew)
        words.say(Follow.Said("c0:a", true, 80_050))
        words.hear(session("a").copy(positionMs = 80_050, at = 2_000))
        assertThat(words.awaits(place)).isFalse()
    }

    @Test
    fun itsOwnWordIsNoReasonToJump() {
        assertThat(Follow.of(session("a"), sounding, 90_000, own = true)).isEqualTo(Follow.Keep(null, null))
        assertThat(Follow.of(session("a"), sounding, 90_000, jumped = true, own = true)).isEqualTo(Follow.Keep(null, null))

        val words = OwnWords()
        fun say(positionMs: Long) = words.say(Follow.Said("c0:a", null, positionMs))
        fun own(positionMs: Long, at: Long, rev: Long = 11): Boolean {
            val s = session("a", rev = rev).copy(positionMs = positionMs, at = at)
            words.hear(s)
            return words.isOwn(s)
        }
        assertThat(own(0, 1_000)).isFalse()
        say(5_000)
        say(9_000)
        say(12_000)
        assertThat(own(0, 1_000)).isFalse() // on their way
        assertThat(own(9_000, 14_000)).isTrue() // (the first was out of date)
        assertThat(own(9_000, 14_000, rev = 12)).isTrue() // a song was queued: still the same word
        assertThat(own(12_000, 18_000)).isTrue()
        assertThat(own(60_000, 18_000)).isFalse() // somebody sought in the same millisecond
        assertThat(own(12_000, 25_000)).isFalse() // and to that very place, later
        assertThat(own(5_000, 30_000)).isFalse()
    }

    @Test
    fun aClockThatBeganAnewWhereItHadComeToIsItsOwnWordStill() {
        val words = OwnWords()
        fun own(positionMs: Long, at: Long, playing: Boolean = true): Boolean {
            val s = session("a").copy(positionMs = positionMs, at = at, playing = playing)
            words.hear(s)
            return words.isOwn(s)
        }
        words.say(Follow.Said("c0:a", true, 9_000))
        assertThat(own(9_000, 14_000)).isTrue()
        assertThat(own(12_500, 17_500)).isTrue() // `play`, though it plays: where it would be anyway
        assertThat(own(12_400, 17_500)).isFalse() // somebody moved it, if not far
        assertThat(own(13_500, 18_500, playing = false)).isFalse() // paused elsewhere
        // `paused`, `playing` and `play` in one go, the second session not seen
        words.say(Follow.Said("c0:a", false, 20_000))
        words.say(Follow.Said("c0:a", true, 20_000))
        assertThat(own(20_000, 30_000, playing = false)).isTrue()
        assertThat(own(20_004, 30_010)).isTrue()
        assertThat(own(20_304, 30_310)).isTrue()
        // but not a place somebody else went to
        words.say(Follow.Said("c0:a", true, 40_000))
        assertThat(own(42_000, 50_000)).isFalse()
        assertThat(own(39_900, 51_000)).isFalse()
    }

    @Test
    fun whatIsUnderWayIsForgottenWithTheConnection() {
        val words = OwnWords()
        val report = Follow.Said("c0:a", null, 30_000)
        words.say(report)
        words.say(Follow.Said("c0:a", false, 31_000))
        val there = session("a").copy(positionMs = 31_000, at = 5_000)
        words.hear(there)
        assertThat(words.isOwn(there)).isTrue()
        assertThat(words.drop()).isEmpty() // both have been shown: the one that was out of date, too
        words.say(report)
        assertThat(words.drop()).containsExactly(report)
        val sought = session("a").copy(positionMs = 30_000, at = 9_000)
        words.hear(sought)
        assertThat(words.isOwn(sought)).isFalse() // to where a report was that never arrived: somebody else's
        assertThat(words.isOwn(there)).isTrue() // (what the session has shown stays this device's own)
        words.forget()
        assertThat(words.isOwn(there)).isFalse()
        words.say(Follow.Said("c4:x", null, 30_000)) // of another entry
        words.hear(sought)
        assertThat(words.isOwn(sought)).isFalse()
    }

    @Test
    fun oneBadSongThatRepeatsFailsAgainWithoutNumbersToo() {
        val failed = PlayerNow(State.Failed, "c0:a", overPlay = 0, failedRev = 10)
        assertThat(Follow.of(session("a", play = 0, rev = 10), failed, 0)).isEqualTo(Follow.Wait)
        assertThat(Follow.of(session("a", play = 0, rev = 11), failed, 0)).isEqualTo(Follow.Load("c0:a", "a", 0, true)) // until the session stops
    }

    @Test
    fun backAfterALossThisDevicesOwnStateIsTheTruthUnlessPlaybackWasAskedForSomething() {
        val before = session("a", rev = 10).copy(positionMs = 20_000, at = 5_000)
        fun back(s: PlaybackSession, now: PlayerNow = sounding) = Follow.back(s, now, before)
        assertThat(back(before)).isEqualTo(Back.State)
        assertThat(back(before, sounding.copy(playing = false))).isEqualTo(Back.State) // paused here meanwhile
        // a song was queued, the order changed, stop after this song: nothing that touches how it plays
        assertThat(back(before.copy(rev = 14, queueRev = 3, mode = "random", stopAfterCurrent = true))).isEqualTo(Back.State)
        // somebody paused, sought, or played it anew: that wins
        assertThat(back(before.copy(rev = 11, playing = false, positionMs = 31_000, at = 16_000))).isEqualTo(Back.Follow)
        assertThat(back(before.copy(rev = 11, positionMs = 90_000, at = 16_000))).isEqualTo(Back.Follow)
        assertThat(back(before.copy(rev = 11, play = 6, positionMs = 0, at = 16_000))).isEqualTo(Back.Follow)
        assertThat(back(session("b", rev = 11))).isEqualTo(Back.Follow)
        assertThat(Follow.back(before, sounding, null)).isEqualTo(Back.Follow) // nothing was followed yet
    }

    @Test
    fun theAnswerToOnesOwnLastReportWasLostWithTheConnection() {
        val before = session("a", rev = 10).copy(positionMs = 0, at = 5_000)
        val answer = before.copy(rev = 11, positionMs = 30_015, at = 35_020)
        val paused = sounding.copy(playing = false)
        fun back(session: PlaybackSession, vararg said: Follow.Said) = Follow.back(session, paused, before, said.toList())
        assertThat(back(answer, Follow.Said("c0:a", null, 30_015))).isEqualTo(Back.State)
        assertThat(back(answer, Follow.Said("c0:a", true, 30_015))).isEqualTo(Back.State)
        assertThat(back(answer.copy(playing = false), Follow.Said("c0:a", false, 30_015))).isEqualTo(Back.State)
        // the same place, but somebody paused it there; another place; another entry
        assertThat(back(answer.copy(playing = false), Follow.Said("c0:a", true, 30_015))).isEqualTo(Back.Follow)
        assertThat(back(answer, Follow.Said("c0:a", true, 29_000))).isEqualTo(Back.Follow)
        assertThat(back(answer, Follow.Said("c4:x", true, 30_015))).isEqualTo(Back.Follow)
        assertThat(back(answer)).isEqualTo(Back.Follow)
    }

    @Test
    fun anyOfTheWordsUnderWayMayBeTheLastTheServerHeard() {
        val before = session("a", rev = 10).copy(positionMs = 0, at = 5_000)
        val sought = Follow.Said("c0:a", null, 80_000)
        val paused = Follow.Said("c0:a", false, 81_000)
        val later = Follow.Said("c0:a", null, 90_000)
        fun back(playing: Boolean, positionMs: Long) =
            Follow.back(before.copy(rev = 12, playing = playing, positionMs = positionMs, at = 35_000), sounding.copy(playing = false), before, listOf(sought, paused, later))
        assertThat(back(true, 80_000)).isEqualTo(Back.State)
        assertThat(back(false, 81_000)).isEqualTo(Back.State)
        assertThat(back(false, 90_000)).isEqualTo(Back.State) // (a position says nothing of playing: paused, as said before it)
        // somebody else had the last word
        assertThat(back(false, 80_000)).isEqualTo(Back.Follow)
        assertThat(back(true, 90_000)).isEqualTo(Back.Follow)
        assertThat(back(true, 10_000)).isEqualTo(Back.Follow)
    }

    @Test
    fun whatPlaysHereAloneGoesOnUnlessAnotherDevicePlays() {
        val nobodys = session("a", playing = false, rev = 11).copy(activeDevice = null, lastDevice = SessionDeviceRef("me", "手机"), positionMs = 20_000)
        fun of(s: PlaybackSession) = Follow.alone(s, "c0:a")
        assertThat(of(nobodys)).isEqualTo(Alone.GoesOn)
        assertThat(of(nobodys.copy(rev = 14, queueRev = 3, mode = "random", positionMs = 60_000))).isEqualTo(Alone.GoesOn) // (queued, sought)
        assertThat(of(nobodys.copy(activeDevice = "you", playing = true))).isEqualTo(Alone.Over)
        assertThat(of(session(null).copy(activeDevice = null))).isEqualTo(Alone.Over)
        // whoever had it last, and has it: that one is silent
        assertThat(of(nobodys.copy(lastDevice = SessionDeviceRef("you", "电脑")))).isEqualTo(Alone.GoesOn)
        assertThat(of(nobodys.copy(activeDevice = "you"))).isEqualTo(Alone.GoesOn)
        // another entry: play means that one
        val other = session("b", "c1:b", playing = false)
        assertThat(of(other.copy(activeDevice = null))).isEqualTo(Alone.Changes)
        assertThat(of(other.copy(activeDevice = "you"))).isEqualTo(Alone.Changes)
        assertThat(of(other.copy(activeDevice = "you", playing = true))).isEqualTo(Alone.Over)
    }

    @Test
    fun whatEndedOrFailedMeanwhileIsSaidWhateverElseChanged() {
        val before = session("a", rev = 10)
        val gone = sounding.copy(goneOnTo = "b", overPlay = 5)
        val touched = session("a", rev = 12).copy(positionMs = 7_000, at = 9_000)
        assertThat(Follow.back(touched, gone, before)).isEqualTo(Back.Ended)
        assertThat(Follow.back(before, PlayerNow(State.Ended, "c0:a", overPlay = 5), before)).isEqualTo(Back.Ended)
        assertThat(Follow.back(session("a", play = 6, rev = 12), gone, before)).isEqualTo(Back.Follow) // it began again there
        assertThat(Follow.back(session("b", "c1:b", play = 6, rev = 12), gone, before)).isEqualTo(Back.Follow)
        // a failure as well, but not to a session that is paused
        val failed = PlayerNow(State.Failed, "c0:a", overPlay = 5)
        assertThat(Follow.back(touched, failed, before)).isEqualTo(Back.Failed)
        assertThat(Follow.back(session("a", rev = 12, playing = false), failed, before)).isEqualTo(Back.Follow)
    }
}
