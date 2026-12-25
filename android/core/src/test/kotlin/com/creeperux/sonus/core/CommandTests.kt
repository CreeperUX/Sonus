package com.creeperux.sonus.core

import com.creeperux.sonus.core.connect.Command
import com.creeperux.sonus.core.connect.Command.Became
import com.creeperux.sonus.core.connect.PlaybackSession
import com.creeperux.sonus.core.connect.SessionContext
import com.creeperux.sonus.core.connect.SessionCurrent
import com.creeperux.sonus.core.connect.SessionDeviceRef
import com.google.common.truth.Truth.assertThat
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import org.junit.Test

/** What became of a command whose answer never came (docs/protocol/connect.md, "A command without an answer"). */
class CommandTests {
    /** As it was when the command was given, at 5,000: this device plays a, and b is next. */
    private val was = PlaybackSession(
        rev = 10, activeDevice = "me", lastDevice = SessionDeviceRef("me", "X"), current = SessionCurrent("c0:a", "a", false), next = "b",
        playing = true, positionMs = 4_000, at = 1_000, durationMs = 200_000, play = 5,
    )
    private val atB = was.copy(rev = 12, current = SessionCurrent("c1:b", "b", false), next = "c", positionMs = 0, at = 6_000, play = 6)
    private val nothing = JsonObject(emptyMap())

    private fun became(action: String, now: PlaybackSession, fields: JsonObject = nothing, heardHere: Boolean = true, paused: Boolean = false, at: Long = 5_000, again: Long = at) =
        Command(action, was, pressed = 0, at, before = "z").became(now, again, { fields }, "me", heardHere, paused)

    @Test
    fun itIsSentAgainWhenNothingHappened() {
        for (action in listOf("next", "play", "add", "mode")) assertThat(became(action, was)).isEqualTo(Became.Nothing)
        // songs were queued since: for what plays that is nothing
        val queued = was.copy(rev = 11)
        assertThat(became("next", queued)).isEqualTo(Became.Nothing)
        assertThat(became("pause", queued)).isEqualTo(Became.Nothing)
        // but it may have been these songs
        assertThat(became("add", queued)).isEqualTo(Became.Unknown)
        // and somebody's later press is not undone
        assertThat(became("next", was.copy(rev = 11, positionMs = 60_000, at = 5_500))).isEqualTo(Became.Unknown)
    }

    @Test
    fun theTimeOfThePressIsTheEarlierOfTheTwo() {
        assertThat(became("next", atB, at = 6_050)).isEqualTo(Became.Nothing) // somebody else went there before
        assertThat(became("next", atB, at = 6_050, again = 5_950)).isEqualTo(Became.Done)
        assertThat(became("next", atB, at = 5_950, again = 6_050)).isEqualTo(Became.Done)
    }

    @Test
    fun whatIsSeenToBeDoneIsNotSaid() {
        assertThat(became("next", atB)).isEqualTo(Became.Done)
        assertThat(became("next", atB.copy(current = SessionCurrent("c2:c", "c", false)))).isEqualTo(Became.Unknown)
        assertThat(became("play", atB)).isEqualTo(Became.Done)
        assertThat(became("pause", atB)).isEqualTo(Became.Unknown)
        assertThat(became("jump", atB, buildJsonObject { put("entry", "c1:b") })).isEqualTo(Became.Done)
        assertThat(became("seek", was.copy(rev = 11, positionMs = 90_000, at = 5_500), buildJsonObject { put("positionMs", 90_000) })).isEqualTo(Became.Done)
        assertThat(became("mode", was.copy(rev = 11, mode = "shuffleTracks"), buildJsonObject { put("mode", "shuffleTracks") })).isEqualTo(Became.Done)
        val album = buildJsonObject { putJsonObject("context") { put("kind", "album"); put("id", "x") } }
        val there = atB.copy(context = SessionContext("album", "x", "X"))
        assertThat(became("playContext", there, album)).isEqualTo(Became.Done)
        assertThat(became("playContext", atB, album)).isEqualTo(Became.Unknown)
        assertThat(became("playContext", there.copy(playing = false), album)).isEqualTo(Became.Unknown)
        assertThat(became("playContext", there.copy(playing = false), album, paused = true)).isEqualTo(Became.Done)
    }

    @Test
    fun previousGoesToTheSongBeforeOrToTheStart() {
        val again = was.copy(rev = 11, positionMs = 0, at = 5_200)
        assertThat(became("previous", again)).isEqualTo(Became.Done)
        assertThat(became("previous", again.copy(positionMs = 3_000, at = 8_300))).isEqualTo(Became.Done) // it plays since
        assertThat(became("previous", again.copy(positionMs = 60_000))).isEqualTo(Became.Unknown) // somebody went there
        assertThat(became("previous", was.copy(rev = 11, positionMs = 8_300, at = 5_300, playing = false))).isEqualTo(Became.Unknown) // it was only paused
        val before = again.copy(current = SessionCurrent("c0:z", "z", false), play = 6)
        assertThat(became("previous", before)).isEqualTo(Became.Done)
        assertThat(became("previous", atB)).isEqualTo(Became.Unknown)
    }

    @Test
    fun theSongThatWasGoneToIsPlayedWhenItStoppedWithThisDevice() {
        val stopped = atB.copy(activeDevice = null, playing = false)
        assertThat(became("next", stopped)).isEqualTo(Became.Stopped)
        assertThat(became("next", stopped, paused = true)).isEqualTo(Became.Done) // it was paused here since
        assertThat(became("next", stopped, heardHere = false)).isEqualTo(Became.Done) // it was for another device
        assertThat(became("next", stopped.copy(lastDevice = SessionDeviceRef("other", "Y")))).isEqualTo(Became.Done)
        assertThat(became("add", stopped)).isEqualTo(Became.Unknown)
    }
}
