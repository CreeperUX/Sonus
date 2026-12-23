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

    /** The place of the copy that was picked: [index], when the song is still there, else the copy nearest to it; −1: gone. */
    fun placeOf(entries: List<String>, id: String, index: Int): Int =
        if (entries.getOrNull(index) == id) index
        else entries.indices.filter { entries[it] == id }.minByOrNull { kotlin.math.abs(it - index) } ?: -1

    fun without(entries: List<String>, index: Int): List<String> = entries.filterIndexed { i, _ -> i != index }

    /** A song put back where it was (at the end, when the playlist is shorter now). */
    fun with(entries: List<String>, index: Int, id: String): List<String> = entries.toMutableList().apply { add(index.coerceIn(0, size), id) }

    /** The entry at [from] at the place [to]. */
    fun moved(entries: List<String>, from: Int, to: Int): List<String> = entries.toMutableList().apply { add(to.coerceIn(0, size - 1), removeAt(from)) }
}
