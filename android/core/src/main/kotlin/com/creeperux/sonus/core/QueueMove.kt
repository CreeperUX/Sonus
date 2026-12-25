package com.creeperux.sonus.core

/** What a move in the queue says ([PlayQueue.move], and the session's `move`): every entry in the new order, the moved
 *  ones, and whether they now belong to the songs queued by hand. */
data class QueueMove(val order: List<String>, val keys: List<String>, val toManual: Boolean) {
    companion object {
        /**
         * One entry moved. The panel shows the songs queued by hand, a line, then the context's; [row] is where the entry
         * goes in that list, itself taken out of it (0: first; the line is a row, too: a place before it is among the songs
         * queued by hand). Null: it stays where it is, or is not in the queue any more.
         */
        fun of(entries: List<QueueEntry>, id: String, row: Int): QueueMove? {
            val moved = entries.firstOrNull { it.id == id } ?: return null
            val manual = entries.filter { it.manual && it !== moved }.map { it.id }
            val context = entries.filter { !it.manual && it !== moved }.map { it.id }
            val to = row.coerceIn(0, manual.size + 1 + context.size)
            val toManual = to <= manual.size
            val order = if (toManual) manual.take(to) + id + manual.drop(to) + context
            else (to - manual.size - 1).let { manual + context.take(it) + id + context.drop(it) }
            if (toManual == moved.manual && order == entries.map { it.id }) return null
            return QueueMove(order, listOf(id), toManual)
        }

        /** One entry a place up (−1) or down (+1), over the line between the two sections as well: 上移 and 下移. */
        fun by(entries: List<QueueEntry>, id: String, step: Int): QueueMove? {
            val at = entries.indexOfFirst { it.id == id }
            if (at < 0) return null
            val to = at + (if (entries[at].manual) 0 else 1) + step // the line is before the context's songs
            return if (to < 0 || to > entries.size) null else of(entries, id, to)
        }
    }
}
