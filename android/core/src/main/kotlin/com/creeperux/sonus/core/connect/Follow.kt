package com.creeperux.sonus.core.connect

import kotlin.math.abs

// What the active device's player does to match the session (docs/protocol/connect.md, "What each device does with a
// session" and Grace), without a player: LocalPlayback says how its player stands, and does what is answered.

/** This device's player, as far as following the session needs to know it. */
data class PlayerNow(
    val state: State,
    /** The session's entry it has; null: none. */
    val key: String? = null,
    val positionMs: Long = 0,
    /** It plays, or would if it had the data. */
    val playing: Boolean = false,
    /** The song it went on to by itself, until the session follows it there. */
    val goneOnTo: String? = null,
    /** The play of the session ([PlaybackSession.play]) that is over here, its song at its end or found unplayable. */
    val overPlay: Long? = null,
    /** Since its song failed, or the server was lost, the session has been seen paused, or the user asked for another try. */
    val rested: Boolean = false,
    /** The rev of the session that was told that this song cannot play. */
    val failedRev: Long? = null,
    /** Something else has the sound for a while (a call): the player waits, and goes on by itself. */
    val suppressed: Boolean = false,
) {
    enum class State {
        /** Nothing is loaded, or not any more. */
        None,
        Loading,
        Ready,
        Ended,

        /** The song cannot play here. */
        Failed,

        /** Nothing is wrong with the song: the server, or the sound output, could not be reached (rule T9). */
        Lost,
    }
}

sealed interface Follow {
    /** Nothing is current: the player is silent. */
    data object Stop : Follow

    /** Another entry, or the same one anew. */
    data class Load(val key: String, val trackId: String, val positionMs: Long, val play: Boolean) : Follow

    /** The session has come to the song the player went on to by itself: the player goes on, and says how it stands. */
    data class Arrived(val key: String) : Follow

    /** The entry the player has: what differs is put right (null: nothing). */
    data class Keep(val seekMs: Long?, val play: Boolean?) : Follow

    /** The song is over here (or failed) and the session is paused: the player is, too, and shows the session's position. */
    data class Rest(val positionMs: Long) : Follow

    /** The session has not heard yet what this device said last. */
    data object Wait : Follow

    companion object {
        /** [want]: the session's position now, in ms; [jumped]: it is not where the session before went on to (somebody sought);
         *  [own]: it is what the server made of this device's own word ([OwnWords]). */
        fun of(session: PlaybackSession, now: PlayerNow, want: Long, jumped: Boolean = false, own: Boolean = false): Follow {
            val cur = session.current ?: return Stop
            fun load() = Load(cur.key, cur.trackId, want, session.playing)
            if (cur.key != now.key) return if (now.goneOnTo == cur.trackId) Arrived(cur.key) else load()
            val numbered = session.play > 0 // (0: a server from before plays had numbers)
            val over = over(session, now)
            if (now.goneOnTo != null) return if (over) Wait else load() // (the same entry begins again: it is not over any more)
            return when (now.state) {
                PlayerNow.State.None, PlayerNow.State.Ended -> when {
                    !session.playing -> Rest(want)
                    // played again when the session plays on (repeat one, play after the end), but for the play that just ended
                    // here, of which the session will hear; without numbers that is seen by the position, near the end
                    if (numbered) over else session.durationMs > 0 && want >= session.durationMs - 2_000 -> Wait
                    else -> load()
                }
                PlayerNow.State.Failed, PlayerNow.State.Lost -> when {
                    !session.playing -> Rest(want)
                    now.rested -> load() // somebody pressed play
                    now.state == PlayerNow.State.Lost -> Wait
                    // it was reported, and the session is at the same entry once more (a list of one song that repeats): by the
                    // number of the play, or, without numbers, because it has changed since
                    if (numbered) !over else now.failedRev != null && session.rev > now.failedRev -> load()
                    else -> Wait
                }
                PlayerNow.State.Loading, PlayerNow.State.Ready -> Keep(
                    // (while the player loads, or waits for a call to end, the session's position runs ahead of it: that alone is
                    // no reason to jump. Nor is its own word, ahead by the way to the server and by what it waited for data)
                    seekMs = want.takeIf { !own && ((now.state == PlayerNow.State.Ready && !now.suppressed) || jumped) && isFar(now.positionMs, want) },
                    play = session.playing.takeIf { it != now.playing },
                )
            }
        }

        /** The session is not where the one [before] went on to by [serverNow]: a command moved it in the song, or began that again. */
        fun jumped(before: PlaybackSession?, session: PlaybackSession, serverNow: Long): Boolean =
            before != null && before.current?.key == session.current?.key &&
                isFar(before.positionAt(serverNow), session.positionAt(serverNow))

        /** Two places in a song, in ms, that are not the same one a little later. */
        fun isFar(one: Long, other: Long): Boolean = abs(one - other) > FAR_MS

        private const val FAR_MS = 1_500L

        private fun over(session: PlaybackSession, now: PlayerNow) = now.overPlay != null && (session.play == 0L || session.play == now.overPlay)

        /**
         * The connection is back and this is still the active device: what it says first. [before]: the session it followed
         * last; [said]: what it said of how it plays that no session has shown yet, in its order. Ended: the song the session is at came to its end here meanwhile
         * (`ended`, and again for the next one when that did, too). Failed: it could not play. State: nothing was asked of
         * playback meanwhile (songs may have been queued, the order changed), so this device's own state is the truth
         * (`playing` or `paused`, where it is), not the welcome's. Follow: as any other session.
         */
        fun back(session: PlaybackSession, now: PlayerNow, before: PlaybackSession?, said: List<Said> = emptyList()): Back {
            if (session.current == null || session.current.key != now.key) return Back.Follow
            if (over(session, now)) {
                if (now.goneOnTo != null || now.state == PlayerNow.State.Ended) return Back.Ended
                if (now.state == PlayerNow.State.Failed && session.playing) return Back.Failed
            }
            return if (before != null && untouched(session, before, said)) Back.State else Back.Follow
        }

        /** Nobody played, paused or sought in the [session] since [before], or it is the answer to something this device [said]
         *  that got lost with the connection (what it said after that then never was heard). */
        private fun untouched(session: PlaybackSession, before: PlaybackSession, said: List<Said>): Boolean {
            if (session.play != before.play || session.current?.key != before.current?.key) return false
            if (session.playing == before.playing && session.positionMs == before.positionMs && session.at == before.at) return true
            var playing = before.playing
            return said.any {
                playing = it.playing ?: playing
                it.key == session.current?.key && session.positionMs == it.positionMs && session.playing == playing
            }
        }

        /** Play was pressed here while the server could not be told, and this device plays by itself, the entry [key]: what
         *  becomes of it now that [session] is known, and is not this device's. What is heard goes on, where it is, whoever
         *  had the session last, unless another device really plays. (A server knows by the hello's `resume` what goes on
         *  after a loss, but not after this device's goodbye.) */
        fun alone(session: PlaybackSession, key: String?): Alone = when {
            session.current == null || (session.activeDevice != null && session.playing) -> Alone.Over
            session.current.key == key -> Alone.GoesOn
            else -> Alone.Changes
        }
    }

    /** What this device said of the entry [key]: `playing`, `paused`, or (null) just a position: where it is, or was sought to. */
    data class Said(val key: String, val playing: Boolean?, val positionMs: Long)

    enum class Back { Ended, Failed, State, Follow }

    enum class Alone {
        /** The session is at the entry that plays here: this device takes it, and gives it its place in the song. */
        GoesOn,

        /** The session is at another entry by now: this device takes it, and plays that. */
        Changes,

        /** Another device plays, or there is nothing to play. */
        Over,
    }
}

/**
 * What this device told the session of how it plays, to know its own words again: as long as a session's position and time are
 * what the server made of them, the player does not go there. On a slow connection each answer would pull it back otherwise, it
 * would say where it is then, and so on.
 */
class OwnWords {
    private val said = ArrayDeque<Follow.Said>() // no session has shown them yet
    private var own: PlaybackSession? = null // the last one that did

    fun say(word: Follow.Said) {
        said += word
        if (said.size > MOST) said.removeFirst()
    }

    /** A session came (asked of every one, in their order): [isOwn] is known after it. */
    fun hear(session: PlaybackSession) {
        fun find(at: (Follow.Said) -> Boolean) = said.indexOfFirst { it.key == session.current?.key && at(it) }
        var i = find { it.positionMs == session.positionMs }
        // (`play` right after the report: the session's clock began anew before anybody saw it, see [isOwn])
        if (i < 0 && session.playing) i = find { it.playing != false && session.positionMs - it.positionMs in 0..ANEW_MS }
        if (i < 0) return
        repeat(i + 1) { said.removeFirst() }
        own = session
    }

    /** The session's position is this device's own word. By its time, too: another device can move it to the very same place;
     *  and not by its time alone: the server can take the report and somebody's seek in the same millisecond. `play` for a
     *  session that plays begins its clock anew where it has come to: that is the same place at any time, so nobody moved it. */
    fun isOwn(session: PlaybackSession): Boolean {
        val o = own ?: return false
        if (o.at == session.at && o.positionMs == session.positionMs) return true
        return o.playing && session.playing && o.current?.key == session.current?.key && session.positionMs - o.positionMs == session.at - o.at
    }

    /** No session has shown that [word] yet, nor one that was said after it. */
    fun awaits(word: Follow.Said): Boolean = word in said

    /** What no session has shown never will be: the connection was lost (its answer is the next one's welcome, or it was not
     *  heard at all), or the player went where somebody else wants it, or to another entry. Answers what it was. */
    fun drop(): List<Follow.Said> = said.toList().also { said.clear() }

    fun forget() {
        said.clear()
        own = null
    }

    private companion object {
        const val MOST = 8 // (a report that came too late is not in any session)
        const val ANEW_MS = 250L
    }
}
