package com.creeperux.sonus.ui.components

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import com.creeperux.sonus.core.MenuItem
import com.creeperux.sonus.core.Menus
import com.creeperux.sonus.core.Playlist
import com.creeperux.sonus.core.QueueEntry
import com.creeperux.sonus.core.QueueMove
import com.creeperux.sonus.core.Track
import com.creeperux.sonus.session.MusicSession
import com.creeperux.sonus.session.Toast
import com.creeperux.sonus.ui.LocalGraph
import com.creeperux.sonus.ui.LocalNav
import com.creeperux.sonus.ui.LocalPlayer
import com.creeperux.sonus.ui.LocalSession
import com.creeperux.sonus.ui.Route
import com.creeperux.sonus.ui.icons.KitIcon
import com.creeperux.sonus.ui.theme.Sonus
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** Does something the user asked for; what went wrong is said. In the app's own scope: a row that goes away with what was
 *  asked (a song taken out of a list) must not take the rest of it along. */
fun CoroutineScope.attempt(session: MusicSession, work: suspend () -> Unit) = launch {
    try {
        work()
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        session.say(Toast(e.message.orEmpty().ifEmpty { "没有成功，稍后再试。" }, isError = true))
    }
}

private val icons = mapOf(
    MenuItem.Play to "play", MenuItem.Shuffle to "shuffle", MenuItem.PlayNow to "play", MenuItem.RemoveFromQueue to "minus", MenuItem.MoveUp to "arrow-up",
    MenuItem.MoveDown to "arrow-down", MenuItem.AddToQueue to "queue", MenuItem.PlayNext to "skip-next", MenuItem.AddToPlaylist to "playlist",
    MenuItem.RemoveFromPlaylist to "minus", MenuItem.RemoveFromLiked to "minus", MenuItem.Radio to "waveform", MenuItem.Like to "heart", MenuItem.Unlike to "heart-filled",
    MenuItem.GoToArtist to "artist", MenuItem.GoToAlbum to "album", MenuItem.Properties to "info", MenuItem.EditRules to "filter", MenuItem.Rename to "edit",
    MenuItem.Delete to "trash",
)

/** A menu of [groups] (core's Menus says which), with a line between them. */
@Composable
fun ActionMenu(groups: List<List<MenuItem>>, expanded: Boolean, onDismiss: () -> Unit, onPick: (MenuItem) -> Unit) {
    val c = Sonus.colors
    DropdownMenu(expanded, onDismiss, containerColor = c.raised) {
        groups.forEachIndexed { i, group ->
            if (i > 0) HorizontalDivider(color = c.divider)
            for (item in group) {
                val danger = item == MenuItem.Delete
                DropdownMenuItem(
                    text = { Text(item.text, style = Sonus.type.body, color = if (danger) c.bad else c.text) },
                    leadingIcon = { KitIcon(icons[item] ?: "more", size = 15.dp, tint = if (danger) c.bad else c.textMuted) },
                    onClick = {
                        onDismiss()
                        onPick(item)
                    },
                    modifier = Modifier.testTag("menu-${item.name}"),
                )
            }
        }
    }
}

/** What a menu holds, worked out as it opens (every row of a list has one), and kept while it closes. */
@Composable
private fun groupsOf(expanded: Boolean, groups: () -> List<List<MenuItem>>): List<List<MenuItem>> {
    val kept = remember { arrayOf(emptyList<List<MenuItem>>()) }
    if (expanded) kept[0] = groups()
    return kept[0]
}

/** A song's menu (rule M1). [playlistId], [index]: the list it is shown in and its place there; [entry]: it waits in the
 *  queue, as this. */
@Composable
fun TrackMenu(t: Track, expanded: Boolean, onDismiss: () -> Unit, playlistId: String? = null, index: Int = -1, entry: QueueEntry? = null) {
    val session = LocalSession.current
    val player = LocalPlayer.current
    val nav = LocalNav.current
    val scope = LocalGraph.current.scope
    var addTo by remember { mutableStateOf(false) }
    var info by remember { mutableStateOf(false) }
    val groups = groupsOf(expanded) {
        if (entry == null) {
            Menus.song(t.liked, session.playlist(playlistId.orEmpty()))
        } else {
            val queue = player.queueEntries
            Menus.queued(t.liked, up = QueueMove.by(queue, entry.id, -1) != null, down = QueueMove.by(queue, entry.id, 1) != null)
        }
    }
    if (groups.isNotEmpty()) {
        ActionMenu(groups, expanded, onDismiss) { item ->
            when (item) {
                MenuItem.PlayNow -> entry?.let { player.queueJump(it.id) }
                MenuItem.RemoveFromQueue -> entry?.let { player.queueRemove(listOf(it.id)) }
                MenuItem.MoveUp, MenuItem.MoveDown -> entry?.let { e -> QueueMove.by(player.queueEntries, e.id, if (item == MenuItem.MoveUp) -1 else 1)?.let(player::queueMove) }
                MenuItem.AddToQueue -> player.queueAdd(listOf(t.id))
                MenuItem.PlayNext -> player.queueAdd(listOf(t.id), next = true)
                MenuItem.AddToPlaylist -> addTo = true
                MenuItem.RemoveFromPlaylist, MenuItem.RemoveFromLiked -> scope.attempt(session) { removeSaying(session, scope, playlistId!!, index, t.id) }
                MenuItem.Radio -> scope.attempt(session) {
                    val radio = session.radioFor(t.id)
                    if (radio == null) session.say(Toast("没有找到相似的歌曲。")) else player.play(radio.first, radio.second, t.id)
                }
                MenuItem.Like, MenuItem.Unlike -> scope.attempt(session) { session.setLiked(t.id, item == MenuItem.Like) }
                MenuItem.GoToArtist -> nav.go(Route.Artist(t.artistId))
                MenuItem.GoToAlbum -> nav.go(Route.Album(t.albumId))
                MenuItem.Properties -> info = true
                else -> Unit
            }
        }
    }
    if (addTo) AddToPlaylistDialog(listOf(t.id)) { addTo = false }
    if (info) TrackInfoDialog(t) { info = false }
}

private suspend fun removeSaying(session: MusicSession, scope: CoroutineScope, playlistId: String, index: Int, trackId: String) {
    val name = session.playlist(playlistId)?.name.orEmpty()
    val undo = session.removeFromPlaylist(playlistId, index, trackId) ?: return
    session.say(Toast("已从“$name”中移除", actionLabel = "撤销") { scope.attempt(session) { undo() } })
}

/**
 * The menu of an album, an artist or a playlist ("album", "artist", "playlist"): on its page, or ([card]) on a card, a
 * library row or a quick tile, where playing comes first (rules M1 and M2).
 */
@Composable
fun CollectionMenu(type: String, id: String, expanded: Boolean, onDismiss: () -> Unit, card: Boolean) {
    val session = LocalSession.current
    val player = LocalPlayer.current
    val nav = LocalNav.current
    val uri = LocalUriHandler.current
    var addTo by remember { mutableStateOf<List<String>?>(null) }
    var renaming by remember { mutableStateOf<Playlist?>(null) }
    var deleting by remember { mutableStateOf<Playlist?>(null) }
    val groups = groupsOf(expanded) {
        val page = when (type) {
            "album" -> Menus.album
            "artist" -> Menus.artist
            else -> session.playlist(id)?.let { Menus.playlist(it, rules = session.rulesPage(id) != null) }.orEmpty()
        }
        if (card) Menus.card(page) else page
    }
    if (groups.isNotEmpty()) {
        ActionMenu(groups, expanded, onDismiss) { item ->
            val (context, ids) = session.contextOf(type, id)
            when (item) {
                MenuItem.Play -> player.play(context, ids)
                MenuItem.Shuffle -> player.play(context, ids, shuffle = true)
                MenuItem.AddToQueue -> player.queueAdd(ids)
                MenuItem.PlayNext -> player.queueAdd(ids, next = true)
                MenuItem.AddToPlaylist -> addTo = ids
                MenuItem.GoToArtist -> session.lib.album(id)?.let { nav.go(Route.Artist(it.artistId)) }
                MenuItem.EditRules -> session.rulesPage(id)?.let(uri::openUri)
                MenuItem.Rename -> renaming = session.playlist(id)
                MenuItem.Delete -> deleting = session.playlist(id)
                else -> Unit
            }
        }
    }
    addTo?.let { AddToPlaylistDialog(it) { addTo = null } }
    renaming?.let { RenamePlaylistDialog(it) { renaming = null } }
    deleting?.let { DeletePlaylistDialog(it) { deleting = null } }
}

@Composable
private fun RenamePlaylistDialog(p: Playlist, onDismiss: () -> Unit) {
    val c = Sonus.colors
    val session = LocalSession.current
    val scope = LocalGraph.current.scope
    var name by remember { mutableStateOf(p.name) }
    AlertDialog(
        onDismissRequest = onDismiss, containerColor = c.raised,
        title = { Text("重命名歌单", color = c.text) },
        text = { OutlinedTextField(name, { name = it.take(80) }, singleLine = true, modifier = Modifier.testTag("playlist-name")) },
        confirmButton = {
            TextButton({
                onDismiss()
                val to = name.trim()
                if (to != p.name) scope.attempt(session) { session.renamePlaylist(p.id, to) }
            }, enabled = name.isNotBlank()) { Text("保存", color = c.accentText) }
        },
        dismissButton = { TextButton(onDismiss) { Text("取消", color = c.textMuted) } },
    )
}

@Composable
private fun DeletePlaylistDialog(p: Playlist, onDismiss: () -> Unit) {
    val session = LocalSession.current
    val nav = LocalNav.current
    val scope = LocalGraph.current.scope
    ConfirmDialog("删除“${p.name}”？", "只删除这个歌单，音乐库里的歌曲不受影响。", "删除", onDismiss) {
        scope.attempt(session) {
            session.deletePlaylist(p.id)
            session.say(Toast("已删除“${p.name}”"))
            if (nav.current == Route.Playlist(p.id)) nav.back()
        }
    }
}

/** Asks before something that cannot be taken back (rule W6): 取消 is the way out, by the back gesture too. */
@Composable
fun ConfirmDialog(title: String, text: String, confirm: String, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    val c = Sonus.colors
    AlertDialog(
        onDismissRequest = onDismiss, containerColor = c.raised,
        title = { Text(title, color = c.text) },
        text = { Text(text, color = c.textMuted) },
        confirmButton = {
            TextButton({
                onDismiss()
                onConfirm()
            }, modifier = Modifier.testTag("confirm")) { Text(confirm, color = c.bad) }
        },
        dismissButton = { TextButton(onDismiss) { Text("取消", color = c.text) } },
    )
}
