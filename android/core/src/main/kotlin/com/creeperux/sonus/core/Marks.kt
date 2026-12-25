package com.creeperux.sonus.core

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** What the user did with a song, as the server has it now. */
data class SongMarks(val id: String, val liked: Boolean, val starredAt: Long?, val playCount: Int, val lastPlayed: Long?)

/** An answer of `getSonusMarks`: the songs whose marks may have changed; [next] is what to ask from the next time. */
data class SonusMarks(val next: String?, val songs: List<SongMarks>)

/**
 * Likes and plays made on the user's other devices (rule L1 of docs/experience/README.md; docs/protocol/connect.md,
 * Marks): when to ask the server what changed, and what of its answer to leave alone. One question at a time, and not more
 * than one in two seconds; told of a change meanwhile, it asks once more after. What the user changes here while a question
 * is under way is newer than its answer: that song is left alone, and asked about again. Used on one thread.
 *
 * @param ask the question: what changed since then (null: everything there is). One that throws has not been answered.
 * @param use takes an answer over, but for the songs that are to be skipped.
 */
class MarksWatch(
    private val scope: CoroutineScope,
    private val everyMs: Long = 2_000,
    private val clock: () -> Long = { System.nanoTime() / 1_000_000 },
    private val ask: suspend (since: String?) -> SonusMarks,
    private val use: (SonusMarks, skip: (String) -> Boolean) -> Unit,
) {
    private var since: String? = null
    private var asking = false
    private var waiting = false
    private var again = false
    private var left = false // something of an answer was left alone
    private var askedAt: Long? = null
    private val underWay = HashMap<String, Int>() // the user's own changes, by song
    private val changed = HashSet<String>() // songs whose own change ended since the question went out

    /** What to ask from the first time: the server's time (ms) from before the library was read. */
    fun from(serverTime: Long) {
        if (since == null) since = serverTime.toString()
    }

    /** Asks, now or as soon as it may. */
    fun want() {
        if (asking) {
            again = true
            return
        }
        if (waiting) return
        waiting = true
        scope.launch {
            val rest = askedAt?.let { it + everyMs - clock() } ?: 0
            if (rest > 0) delay(rest)
            go()
        }
    }

    private suspend fun go() {
        waiting = false
        asking = true
        askedAt = clock()
        changed.clear()
        try {
            val answer = ask(since)
            use(answer) { id -> (id in underWay || id in changed).also { if (it) left = true } }
            if (answer.next != null) since = answer.next // (of an answer that was used only)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            // not now: the next change, connection or look at the app asks again, from the same time
        } finally {
            asking = false
        }
        if (again || (left && underWay.isEmpty())) {
            again = false
            left = false
            want()
        }
    }

    /** Runs a change of the user's own to a song ([work]). */
    suspend fun <T> own(id: String, work: suspend () -> T): T {
        underWay[id] = (underWay[id] ?: 0) + 1
        try {
            return work()
        } finally {
            val more = underWay.getValue(id) - 1
            if (more > 0) underWay[id] = more else underWay -= id
            changed += id
            if (left && underWay.isEmpty() && !asking) {
                left = false
                want()
            }
        }
    }
}
