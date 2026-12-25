package com.creeperux.sonus.core.connect

import com.creeperux.sonus.core.J
import kotlinx.serialization.json.JsonObject

/**
 * A command as it was given, and what became of it when the connection was gone before its answer (docs/protocol/connect.md,
 * "A command without an answer"): the first session of the next connection shows it.
 *
 * @param was the session as it was known when the command was given.
 * @param pressed the time then, by this device's clock.
 * @param at the server's time then, as far as it was known.
 * @param before the song that `previous` would have gone to then, if it was not to begin the same one again.
 */
class Command(val action: String, val was: PlaybackSession, val pressed: Long, val at: Long, val before: String? = null) {
    enum class Became {
        /** The session is as it was, so it was not done: it is sent once more. Nothing is done twice then, and nobody's later
         *  press undone. */
        Nothing,

        /** The session is what was asked for. */
        Done,

        /** The song was gone to unheard, and stopped because this device was away: `play` follows. */
        Stopped,

        /** Something happened meanwhile, this or something else. */
        Unknown,
    }

    /** [session]: as the `welcome` brought it, since what this device says after that changes it, too. [pressedAt]: the server's
     *  time when the command was given, reckoned with what that connection says of its clock. The earlier of that and [at] counts:
     *  what was known then may have been old, and a command that was done would seem to be older than the press. [fields]: those of the
     *  command; [device]: this one; [heardHere]: the song before sounded here when the answer was found lost, and does so still;
     *  [paused]: a pause was pressed here since the command. */
    fun became(session: PlaybackSession, pressedAt: Long, fields: () -> JsonObject, device: String, heardHere: Boolean, paused: Boolean): Became {
        val at = minOf(at, pressedAt)
        return when {
            session.rev == was.rev || (action in OF_THE_PLAY && session.at <= at) -> Became.Nothing
            action in SONGS && heardHere && !paused && session.activeDevice == null && session.lastDevice?.id == device && another(session) -> Became.Stopped
            isDone(session, at, fields(), paused) -> Became.Done
            else -> Became.Unknown
        }
    }

    /** It is another play than it was (a server that does not number them: another entry). */
    private fun another(session: PlaybackSession) = session.play != was.play || session.current?.key != was.current?.key

    private fun isDone(session: PlaybackSession, at: Long, fields: JsonObject, paused: Boolean): Boolean = when (action) {
        "play" -> session.playing
        "pause" -> !session.playing
        "seek" -> session.positionMs == J.numOrNull(fields, "positionMs")?.toLong()
        "next" -> another(session) && session.current != null && session.current.trackId == was.next
        // (or the same song from its start: as if it had begun since)
        "previous" -> session.current != null &&
            if (session.current.key != was.current?.key) session.current.trackId == before else session.at - session.positionMs >= at
        "jump" -> session.current != null && session.current.key == J.str(fields, "entry")
        "playContext" -> J.obj(fields, "context").let { session.context?.kind == J.str(it, "kind") && session.context?.id == J.str(it, "id") } && (session.playing || paused)
        "mode" -> session.mode == J.str(fields, "mode")
        "stopAfterCurrent" -> session.stopAfterCurrent == J.bool(fields, "on")
        "transfer" -> session.activeDevice == J.str(fields, "to")
        else -> false
    }

    companion object {
        /** The commands that go to a song. */
        val SONGS = setOf("next", "previous", "jump", "playContext")

        /** Those about what plays: when nobody gave one, the session's time ([PlaybackSession.at]) is what it was. */
        private val OF_THE_PLAY = SONGS + setOf("play", "pause", "seek")

        /** Those about the music that is heard; a song that was picked is to be played wherever that is. */
        val OF_THE_SOUND = setOf("play", "pause", "seek", "next", "previous")
    }
}
