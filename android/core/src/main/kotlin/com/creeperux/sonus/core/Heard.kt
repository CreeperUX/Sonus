package com.creeperux.sonus.core

import com.creeperux.sonus.core.connect.SessionHeard
import java.security.SecureRandom

/** When a play counts (rule T10 of docs/experience/README.md): half the song was really heard, or four minutes of it. */
object Scrobbling {
    private const val LONG_MS = 240_000L // enough of any song, and of one whose length nobody knows

    fun enough(heardMs: Long, durationMs: Long): Boolean = heardMs >= if (durationMs > 0) minOf(LONG_MS, (durationMs + 1) / 2) else LONG_MS
}

/**
 * How long songs were really heard on this device, and which play each belongs to (docs/protocol/connect.md, Plays). With
 * a server that counts, it is told; otherwise this device counts, by the same rule. The player says here where it is, a few
 * times a second while it sounds and before anything moves: what is jumped over, waiting for data and pauses do not add up,
 * playing muted does. Nothing here plays or asks anything. Not thread-safe: the app uses it on the main thread.
 *
 * @param run names this start of the client: after a restart its time begins at 0 again, and the server adds both.
 * @param clock milliseconds that only go forward; [now] is the time of day.
 */
class Heard(
    val run: String = newRun(),
    private val clock: () -> Long = { System.nanoTime() / 1_000_000 },
    private val now: () -> Long = System::currentTimeMillis,
) {
    /** One time a song is played here. */
    class Play internal constructor(val trackId: String, number: Long?, waits: Boolean) {
        /** The session's number of it; null: this device counts it, or (while it [waits]) nobody knows yet. */
        var number: Long? = number
            internal set

        /** The player went on to it by itself: its number comes with the session, or never. */
        var waits: Boolean = waits
            internal set

        /** How long it sounded here, all in all. */
        var ms: Long = 0
            internal set

        /** When it was first heard (epoch ms). */
        var startedAt: Long? = null
            internal set

        /** It was heard long enough, and that has been seen to (whoever looks after it sets this). */
        var counted: Boolean = false

        internal var said = 0L
    }

    private class Point(val position: Long, val at: Long)

    private val plays = mutableListOf<Play>() // those of the session, in the order they were played
    private var at: Long? = null // the session's play as last heard of
    private var last: Point? = null

    /** The play that is on; null: nothing sounds here for anybody. */
    var current: Play? = null
        private set

    /** A song begins that this device counts itself: there is no session, or its server does not count. */
    fun begin(trackId: String) {
        current = Play(trackId, null, waits = false)
    }

    /** The player went on to the session's next song by itself, before the session knows. */
    fun goOn(trackId: String) {
        current = Play(trackId, null, waits = true).also { plays += it }
    }

    /**
     * The session, which this device plays, is at the play [number] of a song. A song the player went on to by itself gets
     * its number when the session comes there; a play this device had before goes on where it was (playback came back to it,
     * say). Answers the plays that will never get a number, the session having gone elsewhere: this device counts them.
     */
    fun follow(trackId: String, number: Long): List<Play> {
        val next = plays.firstOrNull { it.waits }
        if (next != null) {
            if (number == at) return emptyList() // still at the song before
            if (next.trackId == trackId) {
                next.number = number
                next.waits = false
                at = number
                forgetOld()
                return emptyList()
            }
        }
        val over = leave(keep = false)
        at = number
        if (current?.number == number && current?.trackId == trackId) return over
        val known = plays.firstOrNull { it.number == number && it.trackId == trackId }
        if (known != null) plays -= known
        current = (known ?: Play(trackId, number, waits = false)).also { plays += it }
        forgetOld()
        cut()
        return over
    }

    /** Nothing sounds here for the session any more. Answers the plays that will never get a number. */
    fun leave(): List<Play> = leave(keep = false).also { current = null }

    /** The server does not count (any more: it is another version now): this device counts what waited for a number, the
     *  song that is on too. Answers those that are over. */
    fun settle(): List<Play> = leave(keep = true)

    private fun leave(keep: Boolean): List<Play> {
        val waited = plays.filter { it.waits }
        if (waited.isEmpty()) return emptyList()
        plays -= waited.toSet()
        for (p in waited) p.waits = false
        return if (keep) waited.filter { it !== current } else waited
    }

    /** As many are kept as the server still takes something for: the play that is on and the four before it. */
    private fun forgetOld() {
        val numbered = plays.filter { it.number != null }
        plays -= numbered.dropLast(KEPT).toSet()
    }

    /** Where the sound is, in ms: the time since it was said last was heard, as far as the position moved with it. */
    fun sample(position: Long) {
        val t = clock()
        val was = last
        last = Point(position, t)
        val p = current ?: return
        if (was == null) return
        val ms = minOf(position - was.position, t - was.at + SLACK_MS) // no more than the time that went by
        if (ms <= 0) return
        if (p.startedAt == null) p.startedAt = now() - ms
        p.ms += ms
    }

    /** The sound does not go on from where it was: it stopped, jumped, or another song (or the same one anew) begins. */
    fun cut() {
        last = null
    }

    /** The plays of the session that its server has not been told everything of. */
    fun untold(): List<Play> = plays.filter { it.number != null && it.ms > it.said }

    /** What a report says of a play: all in all, so saying it again changes nothing. Null without a number. */
    fun saying(p: Play): SessionHeard? = p.number?.let { SessionHeard(it, p.trackId, p.ms, run) }

    /** The server has it. */
    fun told(p: Play, what: SessionHeard) {
        p.said = maxOf(p.said, what.ms)
    }

    private companion object {
        const val KEPT = 5
        const val SLACK_MS = 100L // the position and the clock are not read at the very same moment

        fun newRun(): String = ByteArray(9).also(SecureRandom()::nextBytes).joinToString("") { "%02x".format(it) }
    }
}
