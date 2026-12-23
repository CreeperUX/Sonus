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
                    seekMs = want.takeIf { !own && ((now.state == PlayerNow.State.Ready && !now.suppressed) || jumped) && abs(now.positionMs - want) > FAR_MS },
                    play = session.playing.takeIf { it != now.playing },
                )
            }
        }

        /** The session is not where the one [before] went on to by [serverNow]: a command moved it within the same play. */
        fun jumped(before: PlaybackSession?, session: PlaybackSession, serverNow: Long): Boolean =
            before != null && before.current?.key == session.current?.key && before.play == session.play &&
                abs(before.positionAt(serverNow) - session.positionAt(serverNow)) > FAR_MS

        private const val FAR_MS = 1_500L

        private fun over(session: PlaybackSession, now: PlayerNow) = now.overPlay != null && (session.play == 0L || session.play == now.overPlay)

        /**
         * The connection is back and this is still the active device: what it says first. [before]: the session it followed
         * last; [said]: how it said last that it plays. Ended: the song the session is at came to its end here meanwhile
         * (`ended`, and again for the next one when that did, too). Failed: it could not play. State: nothing was asked of
         * playback meanwhile (songs may have been queued, the order changed), so this device's own state is the truth
         * (`playing` or `paused`, where it is), not the welcome's. Follow: as any other session.
         */
        fun back(session: PlaybackSession, now: PlayerNow, before: PlaybackSession?, said: Said? = null): Back {
            if (session.current == null || session.current.key != now.key) return Back.Follow
            if (over(session, now)) {
                if (now.goneOnTo != null || now.state == PlayerNow.State.Ended) return Back.Ended
                if (now.state == PlayerNow.State.Failed && session.playing) return Back.Failed
            }
            return if (before != null && untouched(session, before, said)) Back.State else Back.Follow
        }

        /** Nobody played, paused or sought in the [session] since [before], or it is the answer to what this device [said]
         *  last that got lost with the connection. */
        private fun untouched(session: PlaybackSession, before: PlaybackSession, said: Said?): Boolean {
            if (session.play != before.play || session.current?.key != before.current?.key) return false
            if (session.playing == before.playing && session.positionMs == before.positionMs && session.at == before.at) return true
            return said != null && said.key == session.current?.key && session.positionMs == said.positionMs && session.playing == (said.playing ?: before.playing)
        }
    }

    /** What this device said last of the entry [key]: `playing`, `paused`, or (null) just its position. */
    data class Said(val key: String, val playing: Boolean?, val positionMs: Long)

    enum class Back { Ended, Failed, State, Follow }
}

/**
 * The positions this device told the session, to know its own words again: as long as a session's position and time are what
 * the server made of them, the player does not go there. On a slow connection each answer would pull it back otherwise, it
 * would say where it is then, and so on.
 */
class OwnWords {
    private val said = ArrayDeque<Long>() // not seen in a session yet
    private var at: Long? = null

    fun say(positionMs: Long) {
        said += positionMs
        if (said.size > MOST) said.removeFirst()
    }

    /** Asked of every session that comes, in their order: whether its position is this device's own. By its time: another device
     *  can move it to the very same place. */
    fun isIn(session: PlaybackSession): Boolean {
        val i = said.indexOf(session.positionMs)
        if (i >= 0) {
            repeat(i + 1) { said.removeFirst() }
            at = session.at
        }
        return session.at == at
    }

    fun forget() {
        said.clear()
        at = null
    }

    private companion object {
        const val MOST = 8 // (a report that came too late is not in any session)
    }
}
