package com.creeperux.sonus.core

/** Changes of a playlist's songs, by place: a playlist can hold a song more than once (rule D4 of docs/experience/README.md). */
object PlaylistEdits {
    /** Songs to be added: those the playlist does not hold yet (each once), and those it does. */
    data class Adding(val new: List<String>, val held: List<String>)

    fun adding(entries: List<String>, ids: List<String>): Adding {
        val have = entries.toHashSet()
        val (held, new) = ids.distinct().partition { it in have }
        return Adding(new, held)
    }

    /** What is said once they were added; [held] were not, and can be "added all the same" (仍要添加). */
    fun said(name: String, added: Int, held: Int): String = when {
        added == 0 -> "已经在“$name”里了"
        held == 0 -> "已将 $added 首加入“$name”"
        else -> "已将 $added 首加入“$name”，另外 $held 首已经在里面了"
    }

    /** A song in a playlist as somebody saw it: which one, and where. The playlist may be another by now. */
    data class Copy(val id: String, val index: Int)

    /** Where that copy is: at its place, when the song is still there, else the copy nearest to it; −1: gone. */
    fun placeOf(entries: List<String>, copy: Copy): Int =
        if (entries.getOrNull(copy.index) == copy.id) copy.index
        else entries.indices.filter { entries[it] == copy.id }.minByOrNull { kotlin.math.abs(it - copy.index) } ?: -1

    fun without(entries: List<String>, index: Int): List<String> = entries.filterIndexed { i, _ -> i != index }

    /** [id] put in before [next] (null: at the end). When [next] is gone meanwhile: at the place it had. */
    fun with(entries: List<String>, id: String, next: Copy?): List<String> {
        val at = if (next == null) entries.size else placeOf(entries, next).takeIf { it >= 0 } ?: next.index.coerceIn(0, entries.size)
        return entries.toMutableList().apply { add(at, id) }
    }

    /** [copy] moved to the place before [next] (null: to the end). Null: the song is gone. */
    fun moved(entries: List<String>, copy: Copy, next: Copy?): List<String>? {
        val from = placeOf(entries, copy)
        if (from < 0) return null
        // (the places of the others, without the one that moves: the neighbour can be another copy of the same song)
        val rest = without(entries, from)
        return with(rest, copy.id, next?.let { if (it.index > copy.index) it.copy(index = it.index - 1) else it })
    }
}
