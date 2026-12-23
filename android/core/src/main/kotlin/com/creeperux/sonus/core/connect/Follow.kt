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

    /** The song is over here (or failed) and the session is paused: its position is shown. */
    data class Rest(val positionMs: Long) : Follow

    /** The session has not heard yet what this device said last. */
    data object Wait : Follow

    companion object {
        /** [want]: the session's position now, in ms; [jumped]: it is not where the session before went on to (somebody sought). */
        fun of(session: PlaybackSession, now: PlayerNow, want: Long, jumped: Boolean = false): Follow {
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
                    now.rested || (now.state == PlayerNow.State.Failed && numbered && !over) -> load() // somebody pressed play
                    else -> Wait
                }
                PlayerNow.State.Loading, PlayerNow.State.Ready -> Keep(
                    // (while the player loads the session's position runs ahead of it: that alone is no reason to jump)
                    seekMs = want.takeIf { (now.state == PlayerNow.State.Ready || jumped) && abs(now.positionMs - want) > FAR_MS },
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
         * The connection is back and this is still the active device: what it says first. [lastRev]: the rev of the session it
         * followed last. Ended: the song the session is at came to its end here meanwhile (`ended`, and again for the next one
         * when that did, too). Failed: it could not play. State: nothing was asked of the session meanwhile, so this device's
         * own state is the truth (`playing` or `paused`, where it is), not the welcome's. Follow: as any other session.
         */
        fun back(session: PlaybackSession, now: PlayerNow, lastRev: Long?): Back {
            if (session.current == null || session.current.key != now.key) return Back.Follow
            if (over(session, now)) {
                if (now.goneOnTo != null || now.state == PlayerNow.State.Ended) return Back.Ended
                if (now.state == PlayerNow.State.Failed && session.playing) return Back.Failed
            }
            return if (session.rev == lastRev) Back.State else Back.Follow
        }
    }

    enum class Back { Ended, Failed, State, Follow }
}
