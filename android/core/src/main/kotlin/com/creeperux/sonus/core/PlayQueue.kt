package com.creeperux.sonus.core

import kotlin.random.Random

/** One row of the queue panel: a song queued by hand ("queue"), or what follows in the playing context ("context"). */
data class QueueEntry(val id: String, val trackId: String, val manual: Boolean)

/**
 * What plays and what comes next, exactly as the server's session queue (Sonus Connect v2; its reference is
 * tools/demo-server/connect-session.mjs): the playing context (an album, a playlist … in playback order), the position in
 * it, and the songs queued by hand, which play first. The player asks it for the next song; nothing here plays audio. Not
 * thread-safe: the app uses it on the main thread.
 *
 * While the context is shuffled, each of its songs has its **place**: its index in the context's own order (null: dragged
 * in since the shuffling began). So a song that a list holds twice is two songs.
 */
class PlayQueue(private val lookup: (String) -> Track?, private val random: Random = Random.Default) {
    /** A song queued by hand; [place]: when it was dragged out of the shuffled context, where it was in its own order. */
    private data class Manual(val id: String, val trackId: String, val place: Int? = null)

    private class Song(val id: String, val place: Int?)

    private var context: List<String> = emptyList()
    private var places: List<Int?>? = null // while shuffled: the place of each song of the context
    private var pointerAt = -1
    private var manual: List<Manual> = emptyList()
    private var nextId = 0

    var playContext: PlayContext? = null
        private set
    var current: String? = null
        private set

    /** The entry the current song was when it became current ("c3:t5", "q7"), kept while the queue is rearranged. */
    var currentKey: String? = null
        private set
    var order: PlaybackOrder = PlaybackOrder.Default
    var stopAfterCurrent: Boolean = false

    /** The order or the songs to come changed. */
    var onChanged: (() -> Unit)? = null

    val contextIds: List<String> get() = context
    val pointer: Int get() = pointerAt

    /** Hand-queued songs first, then the rest of the context. */
    val entries: List<QueueEntry>
        get() = manual.map { QueueEntry(it.id, it.trackId, true) } +
            context.drop(pointerAt + 1).mapIndexed { i, t -> QueueEntry("c${pointerAt + 1 + i}:$t", t, false) }

    private fun changed() = onChanged?.invoke()

    private fun at(pointer: Int): String {
        pointerAt = pointer
        val id = context[pointer]
        current = id
        currentKey = "c$pointer:$id"
        return id
    }

    /**
     * Plays from a context: from [startId] (the copy at [startIndex] of [ids], when that is it), or its first song (a random
     * one when shuffling; by album or folder the first of a random one). Returns the song to play, or null when the context
     * has none.
     */
    fun start(context: PlayContext, ids: List<String>, startId: String?, shuffle: Boolean = false, startIndex: Int? = null, arranged: List<String>? = null): String? {
        if (shuffle && !shuffled(order)) order = PlaybackOrder.ShuffleTracks
        val known = ids.filter { lookup(it) != null }
        if (known.isEmpty()) return null
        var start = -1
        if (startId != null && startIndex != null && ids.getOrNull(startIndex) == startId && lookup(startId) != null) {
            start = ids.take(startIndex).count { lookup(it) != null }
        }
        if (start < 0 && startId != null) start = known.indexOf(startId)
        // (an arranged context starts with its first song: the sender put the one to start with there)
        if (start < 0 && arranged != null) start = known.toHashSet().let { own -> arranged.firstOrNull { it in own } }?.let(known::indexOf) ?: -1
        if (start < 0 && grouped(order)) {
            val groups = known.map { groupOf(it, order) }
            val all = groups.distinct()
            start = groups.indexOf(all[random.nextInt(all.size)])
        }
        if (start < 0) start = if (shuffled(order) || order == PlaybackOrder.Random) random.nextInt(known.size) else 0
        begin(known)
        pointerAt = start
        if (shuffled(order)) arrange(order, arranged) else places = null
        if (this.context.isEmpty()) return null
        playContext = context
        at(maxOf(0, pointerAt))
        changed()
        return current
    }

    /** Takes over a queue saved elsewhere (continue on another device). */
    fun adopt(context: PlayContext, ids: List<String>, current: String): String? {
        val known = ids.filter { lookup(it) != null }
        if (current !in known) return null
        begin(known)
        if (!shuffled(order)) places = null
        manual = emptyList()
        playContext = context
        at(known.indexOf(current))
        changed()
        return current
    }

    /**
     * Sonus Connect version 2: the queue as the server holds it (the server runs this same logic; the app shows its
     * result): the context in playback order, the pointer, the hand-queued songs with the server's keys, the current song
     * with its key, and the order. [onChanged] is called only when something differs.
     */
    fun mirror(
        context: PlayContext?, order: List<String>, pointer: Int, manual: List<Pair<String, String>>, current: String?, currentKey: String?,
        playbackOrder: PlaybackOrder, stopAfterCurrent: Boolean,
    ) {
        val queued = manual.map { (id, t) -> Manual(id, t) }
        if (playContext == context && pointerAt == pointer && this.current == current && this.currentKey == currentKey && this.order == playbackOrder &&
            this.stopAfterCurrent == stopAfterCurrent && this.context == order && this.manual == queued
        ) {
            return
        }
        this.context = order.toList()
        places = if (shuffled(playbackOrder)) order.indices.toList() else null // (the server alone knows the context's own order)
        pointerAt = pointer
        this.manual = queued
        playContext = context
        this.current = current
        this.currentKey = currentKey
        this.order = playbackOrder
        this.stopAfterCurrent = stopAfterCurrent
        changed()
    }

    /**
     * The song that follows when the current one ends — what [next] (ended = true) will return — without moving there
     * (to load it early), or null when that is not a different song known now (stop after current, repeat one, random).
     */
    fun peek(): String? {
        if (stopAfterCurrent || order == PlaybackOrder.RepeatTrack) return null
        if (manual.isNotEmpty()) return manual[0].trackId
        if (order == PlaybackOrder.Random) return null
        if (pointerAt + 1 < context.size) return context[pointerAt + 1]
        return if ((order == PlaybackOrder.RepeatPlaylist || shuffled(order)) && context.isNotEmpty()) context[0] else null
    }

    /**
     * The song [next] (ended = false) will move to when the user skips forward, without moving — unlike [peek], repeat
     * one and stop-after-current still move on when skipped manually. Null at the end of a non-repeating list, or in
     * [PlaybackOrder.Random] when the manual queue is empty (the next song is chosen on the skip).
     */
    fun peekNext(): String? {
        if (manual.isNotEmpty()) return manual[0].trackId
        if (order == PlaybackOrder.Random) return null
        if (context.isEmpty()) return null
        if (pointerAt + 1 < context.size) return context[pointerAt + 1]
        return if (order == PlaybackOrder.RepeatPlaylist || shuffled(order)) context[0] else null
    }

    /** A hand-queued song plays: the context's song at the pointer is the one before it. */
    private val playsManual: Boolean get() = currentKey?.startsWith('q') == true && pointerAt in context.indices

    /**
     * The song [previous] will move to, without moving: while a hand-queued song plays, the context song before it;
     * otherwise the previous song in the context (wrapping for repeat-all and shuffled orders). Null at the start of a
     * non-repeating list, or in [PlaybackOrder.Random] when not returning from a hand-queued song.
     */
    fun peekPrevious(): String? {
        if (playsManual) return context[pointerAt]
        if (order == PlaybackOrder.Random) return null
        if (context.isEmpty()) return null
        if (pointerAt - 1 >= 0) return context[pointerAt - 1]
        return if (order == PlaybackOrder.RepeatPlaylist || shuffled(order)) context.last() else null
    }

    /** Whether [next] (ended = false) can move to a song (including [PlaybackOrder.Random] while context is non-empty). */
    fun hasNext(): Boolean = peekNext() != null || (order == PlaybackOrder.Random && context.isNotEmpty())

    /** Whether [previous] can move to a song (including [PlaybackOrder.Random] while context is non-empty). */
    fun hasPrevious(): Boolean = peekPrevious() != null || (order == PlaybackOrder.Random && context.isNotEmpty())

    /** Which one of [ids] plays, when they are the context, in its own order: a list can hold the song twice. Null: not known. */
    fun placeIn(ids: List<String>): Int? = if (shuffled(order) || playsManual || pointerAt < 0 || context != ids) null else pointerAt

    /** Moves to the next song (hand-queued first). Null: the end, playback stops. */
    fun next(ended: Boolean = false): String? {
        if (ended && stopAfterCurrent) {
            stopAfterCurrent = false
            return null
        }
        if (ended && order == PlaybackOrder.RepeatTrack) return current
        if (manual.isNotEmpty()) {
            val m = manual[0]
            current = m.trackId
            currentKey = m.id
            manual = manual.drop(1)
            changed()
            return current
        }
        return step(1)
    }

    /** Moves to the previous song in the context (null at the start, unless repeating). While a hand-queued song plays,
     *  that is the context song that played before it. */
    fun previous(): String? {
        if (playsManual) {
            at(pointerAt)
            changed()
            return current
        }
        return step(-1)
    }

    private fun step(dir: Int): String? {
        if (context.isEmpty()) return null
        var to = pointerAt + dir
        if (order == PlaybackOrder.Random) to = random.nextInt(context.size)
        if (to !in context.indices) {
            if (order == PlaybackOrder.RepeatPlaylist || shuffled(order)) to = if (dir > 0) 0 else context.size - 1
            else return null
        }
        at(to)
        changed()
        return current
    }

    /**
     * Changes the playback order, arranging the context again when shuffling starts, changes or stops (assigning [order]
     * alone does not rearrange). The song that plays goes on; the context goes on from where it is: the song at the pointer,
     * which is not the song that plays while a hand-queued one does. [arranged]: albums or folders in the order somebody else
     * shuffled them.
     */
    fun changeOrder(order: PlaybackOrder, arranged: List<String>? = null) {
        val was = this.order
        this.order = order
        if (context.isEmpty()) {
            places = if (shuffled(order)) emptyList() else null // (what is dragged into it while it is shuffled has no place)
        } else if (shuffled(order) || shuffled(was)) {
            // albums and folders arranged here have their songs as the list has them: from its own order again
            val again = grouped(order) && arranged == null
            if (shuffled(was) && (!shuffled(order) || again)) unshuffle()
            if (shuffled(order)) {
                if (!shuffled(was) || again) begin(context) // what to come back to: the order as it is now, drags included
                arrange(order, arranged)
            }
        }
        changed()
    }

    /** The context in its own order, its places given. */
    private fun begin(ids: List<String>) {
        context = ids.toList()
        places = ids.indices.toList()
        forget()
    }

    /** The places of songs dragged out are of the shuffling that is over. */
    private fun forget() {
        manual = manual.map { if (it.place == null) it else it.copy(place = null) }
    }

    /** Back from shuffling: the context's own order, without the songs removed from the queue meanwhile. The songs that were
     *  dragged into it while it was shuffled are not in that order: those still to come follow where the context is, those that
     *  played stay behind the song they followed. */
    private fun unshuffle() {
        val at = places ?: return
        val after = hashMapOf<Int, MutableList<String>>(-1 to mutableListOf()) // a place (−1: before the first) → the dragged songs behind it
        var last = -1
        var played = 0
        at.forEachIndexed { i, place ->
            if (place == null) {
                val behind = after.getValue(last)
                behind += context[i]
                if (i <= pointerAt) played = behind.size
            } else if (i <= pointerAt) {
                last = place
                played = 0
                after[place] = mutableListOf()
            }
        }
        val own = context.mapIndexedNotNull { i, id -> at[i]?.let { Song(id, it) } }.sortedBy { it.place }
        val back = ArrayList<String>(context.size)
        back += after.getValue(-1)
        pointerAt = played - 1
        for (s in own) {
            if (s.place == last) pointerAt = back.size + played
            back += s.id
            after[s.place]?.let { back += it }
        }
        context = back
        places = null
        forget()
    }

    /** Shuffles the context: its songs with their places, going on from the one at the pointer. */
    private fun arrange(order: PlaybackOrder, arranged: List<String>?) {
        val songs = context.mapIndexed { i, id -> Song(id, places?.getOrNull(i)) }
        val at = songs.getOrNull(pointerAt)
        val to: List<Song> = if (order == PlaybackOrder.ShuffleTracks) {
            listOfNotNull(at) + shuffle(songs.filter { it !== at })
        } else if (arranged != null) {
            // as the sender arranged them: each id takes the first song of that id left, the one at the pointer first
            val left = HashMap<String, ArrayDeque<Song>>()
            at?.let { left.getOrPut(it.id) { ArrayDeque() } += it }
            for (s in songs) if (s !== at) left.getOrPut(s.id) { ArrayDeque() } += s
            arranged.filter { lookup(it) != null }.map { left[it]?.removeFirstOrNull() ?: Song(it, null) }
        } else {
            val groups = songs.groupBy { groupOf(it.id, order) }
            val first = at?.let { groupOf(it.id, order) }
            (listOfNotNull(first) + shuffle(groups.keys.filter { it != first })).flatMap(groups::getValue)
        }
        context = to.map { it.id }
        places = to.map { it.place }
        pointerAt = to.indexOfFirst { it === at } // (−1: before any, or an arranged order without it: nothing of it has played)
    }

    /** What keeps songs together when shuffling by album or folder. */
    private fun groupOf(id: String, order: PlaybackOrder): String =
        if (order == PlaybackOrder.ShuffleAlbums) lookup(id)?.albumId.orEmpty() else folderOf(lookup(id)?.path.orEmpty())

    fun add(trackIds: List<String>, next: Boolean = false) {
        val added = trackIds.filter { lookup(it) != null }.map { Manual("q${++nextId}", it) }
        manual = if (next) added + manual else manual + added
        changed()
    }

    /** A drag in the queue panel: [order] is every entry id in the new order, [keys] the moved ones, which now belong to
     *  [toManual]'s section ([QueueMove] works them out). */
    fun move(order: List<String>, keys: List<String>, toManual: Boolean) {
        val from = pointerAt + 1
        val placeOf = HashMap<String, Int?>()
        for (m in manual) placeOf[m.id] = m.place
        for (i in from until context.size) placeOf["c$i:${context[i]}"] = places?.getOrNull(i)
        val byId = entries.associateBy { it.id }
        val moved = keys.toHashSet()
        val placed = order.mapNotNull { byId[it] }.map { if (it.id in moved) it.copy(manual = toManual) else it }
        manual = placed.filter { it.manual }.map { Manual(if (it.id.startsWith('q')) it.id else "q${++nextId}", it.trackId, placeOf[it.id]) }
        val rest = placed.filter { !it.manual }
        context = context.take(from) + rest.map { it.trackId }
        places = places?.let { p -> p.take(from) + rest.map { placeOf[it.id] } }
        changed()
    }

    fun remove(entryIds: Collection<String>) {
        val ids = entryIds.toHashSet()
        // a context entry is "c<index>:<song>": only removed when that index still holds that song and is still to come
        // (an id from a menu left open across a song change must not remove another song)
        val contextIndexes = ids.filter { it.startsWith('c') }.map(::contextIndex).filter { it >= 0 }.toHashSet()
        manual = manual.filter { it.id !in ids }
        context = context.filterIndexed { i, _ -> i !in contextIndexes }
        places = places?.filterIndexed { i, _ -> i !in contextIndexes }
        changed()
    }

    fun clear(manualSection: Boolean) {
        if (manualSection) {
            manual = emptyList()
        } else {
            context = context.take(pointerAt + 1)
            places = places?.take(pointerAt + 1)
        }
        changed()
    }

    private fun contextIndex(entryId: String): Int {
        val colon = entryId.indexOf(':')
        if (colon < 2) return -1
        val digits = entryId.substring(1, colon)
        if (!digits.all(Char::isDigit)) return -1
        val i = digits.toIntOrNull() ?: return -1
        return if (i > pointerAt && i < context.size && context[i] == entryId.substring(colon + 1)) i else -1
    }

    /** Jumps to a queue entry; returns its song. */
    fun jump(entryId: String): String? {
        val e = entries.firstOrNull { it.id == entryId } ?: return null
        if (e.manual) manual = manual.filter { it.id != entryId } else pointerAt = entryId.substring(1, entryId.indexOf(':')).toInt()
        current = e.trackId
        currentKey = entryId
        changed()
        return current
    }

    /** The queue as saved on the server: what played, the current song, what comes (hand-queued first), at most 500
     *  songs around the current one. */
    fun forServer(): List<String> = snapshot().first

    /** [forServer]'s list and the current song's place in it (a song may be there twice): what another device takes over
     *  (Sonus Connect). */
    fun snapshot(): Pair<List<String>, Int> {
        val c = current ?: return emptyList<String>() to -1
        val before = context.take(pointerAt + 1).toMutableList()
        if (before.isEmpty() || before.last() != c || playsManual) before += c
        val all = before + manual.map { it.trackId } + context.drop(pointerAt + 1)
        val from = maxOf(0, before.size - 100)
        return all.drop(from).take(500) to before.size - 1 - from
    }

    private fun <T> shuffle(items: List<T>): List<T> {
        val list = items.toMutableList()
        for (i in list.lastIndex downTo 1) {
            val j = random.nextInt(i + 1)
            val x = list[i]
            list[i] = list[j]
            list[j] = x
        }
        return list
    }

    companion object {
        /** Albums or folders kept together. */
        fun grouped(o: PlaybackOrder) = o == PlaybackOrder.ShuffleAlbums || o == PlaybackOrder.ShuffleFolders

        fun shuffled(o: PlaybackOrder) = o == PlaybackOrder.ShuffleTracks || grouped(o)

        /** The folder of a path, either separator ("A/B/1.flac" → "A/B"). */
        fun folderOf(path: String): String {
            val i = maxOf(path.lastIndexOf('/'), path.lastIndexOf('\\'))
            return if (i < 0) "" else path.substring(0, i)
        }
    }
}
