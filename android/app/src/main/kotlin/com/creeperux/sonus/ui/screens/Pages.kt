package com.creeperux.sonus.ui.screens

import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.creeperux.sonus.core.AlbumType
import com.creeperux.sonus.core.ArtistInfo
import com.creeperux.sonus.core.Formats
import com.creeperux.sonus.core.PlaylistEdits
import com.creeperux.sonus.core.PlaylistKind
import com.creeperux.sonus.core.Track
import com.creeperux.sonus.ui.Layout
import com.creeperux.sonus.ui.LocalGraph
import com.creeperux.sonus.ui.LocalLayout
import com.creeperux.sonus.ui.LocalPlayer
import com.creeperux.sonus.ui.LocalSession
import com.creeperux.sonus.ui.components.CardFor
import com.creeperux.sonus.ui.components.Chip
import com.creeperux.sonus.ui.components.CollectionMenu
import com.creeperux.sonus.ui.components.Cover
import com.creeperux.sonus.ui.components.EmptyState
import com.creeperux.sonus.ui.components.Grip
import com.creeperux.sonus.ui.components.PlayButton
import com.creeperux.sonus.ui.components.PlaylistCover
import com.creeperux.sonus.ui.components.RoundButton
import com.creeperux.sonus.ui.components.SectionHeader
import com.creeperux.sonus.ui.components.TrackRow
import com.creeperux.sonus.ui.components.attempt
import com.creeperux.sonus.ui.components.pageTint
import com.creeperux.sonus.ui.components.playlistKind
import com.creeperux.sonus.ui.components.px
import com.creeperux.sonus.ui.components.rememberCoverColor
import com.creeperux.sonus.ui.components.rememberReorder
import com.creeperux.sonus.ui.StatusBarScrim
import com.creeperux.sonus.ui.entrance
import com.creeperux.sonus.ui.pageTop
import com.creeperux.sonus.ui.theme.Shapes
import com.creeperux.sonus.ui.theme.Sonus
import com.creeperux.sonus.ui.theme.SonusValues
import com.creeperux.sonus.ui.theme.Tints

/**
 * A page's header (ViewParts.cs:207-260): the art with a shadow, what it is, the title, a line of facts, then play,
 * shuffle and more. On the phone the art is centred above the text; on the tablet it sits beside it, as on Windows.
 */
@Composable
fun Hero(
    kind: String,
    title: String,
    facts: String,
    contextKind: String,
    contextId: String,
    tint: Color?,
    art: @Composable (Dp, Shape) -> Unit,
    artShape: Shape = RoundedCornerShape(Shapes.panel),
    extra: String? = null,
    ids: List<String>? = null,
    buttons: (@Composable () -> Unit)? = null,
) {
    val c = Sonus.colors
    val session = LocalSession.current
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    val phone = LocalLayout.current == Layout.Phone
    val round = artShape == CircleShape // an artist
    val here = state.context?.let { it.kind == contextKind && it.id == contextId } == true
    var menu by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth().pageTint(tint).pageTop().padding(horizontal = pageEdge()).padding(top = 8.dp, bottom = 8.dp)) {
        BackRow()
        if (phone) {
            Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                Box(Modifier.shadow(24.dp, artShape)) { art(if (round) SonusValues.Size.artistCoverPhone else SonusValues.Size.pageCoverPhone, artShape) }
            }
            Spacer(Modifier.height(20.dp))
            Text(kind, style = Sonus.type.caption.copy(fontWeight = androidx.compose.ui.text.font.FontWeight.Bold), color = c.text)
            Text(title, style = Sonus.type.pageTitle, color = c.text, maxLines = 3, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { heading() }.testTag("page-title"))
        } else {
            Row(verticalAlignment = Alignment.Bottom) {
                Box(Modifier.shadow(24.dp, artShape)) { art(if (round) SonusValues.Size.artistCoverTablet else SonusValues.Size.pageCoverTablet, artShape) }
                Spacer(Modifier.width(24.dp))
                Column(Modifier.weight(1f)) {
                    Text(kind, style = Sonus.type.bodySmall.copy(fontWeight = androidx.compose.ui.text.font.FontWeight.Bold), color = c.text)
                    Text(title, style = Sonus.type.hero, color = c.text, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { heading() }.testTag("page-title"))
                }
            }
        }
        Spacer(Modifier.height(8.dp))
        Text(facts, style = Sonus.type.bodySmall, color = c.text, maxLines = 2, overflow = TextOverflow.Ellipsis)
        if (extra != null) Text(extra, style = Sonus.type.caption, color = c.textMuted)
        Spacer(Modifier.height(16.dp))
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            PlayButton(here && state.isActive, 56.dp, {
                if (here) player.togglePlay() else session.contextOf(contextKind, contextId, ids).let { (ctx, list) -> player.play(ctx, list) }
            }, Modifier.testTag("play-page"))
            RoundButton("shuffle", "随机播放", { session.contextOf(contextKind, contextId, ids).let { (ctx, list) -> player.play(ctx, list, shuffle = true) } }, raised = true, size = 48.dp)
            if (contextKind != "genre") {
                Box {
                    RoundButton("more", "更多", { menu = true }, Modifier.testTag("page-menu"), raised = true, size = 48.dp)
                    CollectionMenu(contextKind, contextId, menu, { menu = false }, card = false)
                }
            }
            buttons?.invoke()
        }
    }
}

/**
 * The page of what plays (its album or playlist) opens at the song that plays, in the middle of the view, once (the
 * Windows TrackList's JumpToPlaying). [rowOf] gives the list's item of a song, or null while the songs are not there yet
 * (a playlist read from the server comes after the page): it is tried again when [rows] changes.
 */
@Composable
fun JumpToPlaying(list: LazyListState, kind: String, id: String, rows: Int, rowOf: (String) -> Int?) {
    val player = LocalPlayer.current
    var done by rememberSaveable(kind, id) { mutableStateOf(false) }
    LaunchedEffect(kind, id, rows) {
        if (done) return@LaunchedEffect
        val s = player.state.value
        val ctx = s.context
        val current = s.trackId
        if (ctx == null || current == null || ctx.kind != kind || ctx.id != id) {
            done = true
            return@LaunchedEffect
        }
        val row = rowOf(current) ?: return@LaunchedEffect
        done = true
        list.scrollToItem(row)
        // then centred, once its row is laid out
        val info = list.layoutInfo
        val item = info.visibleItemsInfo.firstOrNull { it.index == row } ?: return@LaunchedEffect
        val viewport = info.viewportEndOffset - info.viewportStartOffset
        list.scrollBy((item.offset - (viewport - item.size) / 2).toFloat())
    }
}

/** The songs of a page, numbered (an album) or with covers (a playlist, a search). A tap plays [ids] (the songs shown, unless
 *  the page shows a part of them) from the song at that very place: a playlist can hold a song twice. */
fun LazyListScope.trackItems(tracks: List<Track>, contextKind: String, contextId: String, covers: Boolean, ids: List<String>? = null) {
    itemsIndexed(tracks, key = { i, t -> "$i:${t.id}" }) { i, t ->
        val session = LocalSession.current
        val player = LocalPlayer.current
        TrackRow(
            t, if (covers || contextKind != "album" || t.number <= 0) i + 1 else t.number, covers,
            onClick = {
                val (ctx, list) = session.contextOf(contextKind, contextId, ids ?: tracks.map { it.id })
                player.play(ctx, list, t.id, startIndex = if (list.getOrNull(i) == t.id) i else list.indexOf(t.id))
            },
            modifier = Modifier.entrance(i + 1).padding(horizontal = pageEdge() - 8.dp).testTag("track-row"),
            showAlbum = contextKind != "album",
        )
    }
}

/** An album (LibraryPages.cs:108-136). */
@Composable
fun AlbumPage(id: String) {
    val c = Sonus.colors
    val session = LocalSession.current
    val lib by session.libraryState.collectAsState()
    val a = lib.album(id)
    if (a == null) {
        EmptyState("找不到这张专辑。", icon = "album", modifier = Modifier.pageTop())
        return
    }
    val tracks = a.trackIds.mapNotNull(lib::track)
    val tint = rememberCoverColor(session.coverUrl(id, 64))
    val first = tracks.firstOrNull()
    val discs = tracks.map { it.disc }.distinct()
    val list = rememberLazyListState()
    JumpToPlaying(list, "album", id, tracks.size) { song ->
        // the hero, then the songs (under a heading per disc when there are several)
        var row = 1
        var found: Int? = null
        for (d in discs) {
            if (discs.size > 1) row++
            for (t in tracks.filter { it.disc == d }) {
                if (t.id == song && found == null) found = row
                row++
            }
        }
        found
    }
    Box(Modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize().testTag("album-page"), state = list, contentPadding = PaddingValues(bottom = 32.dp)) {
            item {
                Hero(
                    Formats.albumType(a.type), a.title,
                    listOf(a.artist, a.year.takeIf { it > 0 }?.toString(), "${Formats.songs(tracks.size)}，${Formats.longDuration(tracks.sumOf { it.duration })}").filterNotNull().joinToString(" · "),
                    "album", id, tint,
                    art = { s, shape -> Cover(session.coverUrl(id, s.px()), s, shape = shape) },
                    extra = first?.let { Formats.quality(it) },
                )
            }
            if (discs.size > 1) {
                for (d in discs) {
                    item("disc$d") { Text("碟片 $d", style = Sonus.type.panelHeading, color = c.textMuted, modifier = Modifier.padding(start = 24.dp, top = 16.dp, bottom = 4.dp)) }
                    trackItems(tracks.filter { it.disc == d }, "album", id, covers = false, ids = a.trackIds)
                }
            } else {
                trackItems(tracks, "album", id, covers = false)
            }
            item {
                Text(
                    listOfNotNull(a.year.takeIf { it > 0 }?.let { "发行于 $it 年" }, a.label.takeIf { it.isNotEmpty() }?.let { "© $it" }).joinToString(" "),
                    style = Sonus.type.caption, color = c.textMuted, modifier = Modifier.padding(24.dp),
                )
            }
        }
        StatusBarScrim(list)
    }
}

/** An artist (LibraryPages.cs:199-268): popular songs, the records, the biography, artists of the same genre. */
@Composable
fun ArtistPage(id: String) {
    val c = Sonus.colors
    val session = LocalSession.current
    val lib by session.libraryState.collectAsState()
    val ar = lib.artist(id)
    if (ar == null) {
        EmptyState("找不到这位艺人。", icon = "artist", modifier = Modifier.pageTop())
        return
    }
    val albums = ar.albumIds.mapNotNull(lib::album).sortedByDescending { it.year }
    val songs = lib.artistTracks(id).mapNotNull(lib::track)
    val popular = songs.sortedByDescending { it.playCount }
    var showMore by remember { mutableStateOf(false) }
    var records by remember { mutableStateOf("album") }
    val tint = rememberCoverColor(session.coverUrl(albums.firstOrNull()?.id, 64))
    val info by produceState<ArtistInfo?>(null, id) { value = runCatching { session.artistInfo(id) }.getOrNull() }
    val uri = LocalUriHandler.current
    val list = rememberLazyListState()
    Box(Modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(bottom = 32.dp)) {
            item {
                Hero(
                    "艺人" + if (ar.genre != "—") " · ${ar.genre}" else "", ar.name,
                    "${albums.size} 张专辑 · ${Formats.songs(songs.size)}", "artist", id, tint,
                    art = { s, _ -> Cover(session.coverUrl(albums.firstOrNull()?.id, s.px()), s, shape = CircleShape, placeholder = "artist") },
                    artShape = CircleShape,
                )
            }
            item { SectionHeader("热门", Modifier.padding(horizontal = pageEdge()).padding(top = 16.dp, bottom = 4.dp)) }
            trackItems(popular.take(if (showMore) 10 else 5), "artist", id, covers = true, ids = popular.map { it.id })
            if (popular.size > 5) {
                item {
                    Text(if (showMore) "收起" else "显示更多", style = Sonus.type.bodySmall, color = c.textMuted, modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp).then(Modifier.testTag("more-popular")).clickableText { showMore = !showMore })
                }
            }
            item {
                Column(Modifier.padding(top = 20.dp)) {
                    SectionHeader("唱片", Modifier.padding(horizontal = pageEdge()))
                    Row(Modifier.padding(horizontal = pageEdge(), vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Chip("专辑", records == "album", { records = "album" })
                        Chip("单曲和 EP", records == "single", { records = "single" })
                    }
                    val shown = albums.filter { (it.type == AlbumType.Single || it.type == AlbumType.Ep) == (records == "single") }
                    LazyRow(contentPadding = PaddingValues(horizontal = pageEdge()), horizontalArrangement = Arrangement.spacedBy(cardGap())) {
                        items(shown, key = { it.id }) { CardFor("album", it.id, cardWidth()) }
                    }
                    if (shown.isEmpty()) Text("没有${if (records == "album") "专辑" else "单曲和 EP"}。", style = Sonus.type.muted, color = c.textMuted, modifier = Modifier.padding(horizontal = pageEdge()))
                }
            }
            info?.takeIf { it.biography.isNotEmpty() || it.url != null }?.let { bio ->
                item {
                    Column(Modifier.padding(horizontal = pageEdge(), vertical = 16.dp).padding(top = 12.dp)) {
                        SectionHeader("简介")
                        Spacer(Modifier.height(8.dp))
                        if (bio.biography.isNotEmpty()) Text(bio.biography, style = Sonus.type.body, color = c.textMuted, maxLines = 6, overflow = TextOverflow.Ellipsis)
                        bio.url?.let { link -> Text("在 Last.fm 上阅读全文", style = Sonus.type.bodySmall, color = c.accentText, modifier = Modifier.padding(top = 8.dp).clickableText { uri.openUri(link) }) }
                    }
                }
            }
            val similar = lib.artists.filter { it.id != id && it.genre == ar.genre && ar.genre != "—" && it.albumIds.isNotEmpty() }.take(12)
            if (similar.isNotEmpty()) {
                item {
                    Column(Modifier.padding(top = 12.dp)) {
                        SectionHeader("同流派艺人", Modifier.padding(horizontal = pageEdge()))
                        Spacer(Modifier.height(8.dp))
                        LazyRow(contentPadding = PaddingValues(horizontal = pageEdge()), horizontalArrangement = Arrangement.spacedBy(cardGap())) {
                            items(similar, key = { it.id }) { CardFor("artist", it.id, cardWidth()) }
                        }
                    }
                }
            }
        }
        StatusBarScrim(list)
    }
}

/** A song of a playlist and its place there (it may be there twice). */
private data class PlaylistRow(val index: Int, val track: Track) {
    val key: String get() = "$index:${track.id}"
    val copy: PlaylistEdits.Copy get() = PlaylistEdits.Copy(track.id, index)
}

/** A playlist (LibraryPages.cs:140-195): 我喜欢的音乐, the whole library, or one of the server's playlists. The songs of one's
 *  own can be put in another order (rule L5): 调整顺序 shows a grip on each row. */
@Composable
fun PlaylistPage(id: String) {
    val session = LocalSession.current
    val player = LocalPlayer.current
    val scope = LocalGraph.current.scope
    val playlists by session.playlistsState.collectAsState()
    val lib by session.libraryState.collectAsState()
    val state by player.state.collectAsState()
    session.revisionState.collectAsState().value
    val p = playlists.firstOrNull { it.id == id }
    if (p == null) {
        EmptyState("找不到这个歌单。", icon = "playlist", modifier = Modifier.pageTop())
        return
    }
    val rows = remember(p.entries, lib) { p.entries.mapIndexedNotNull { i, song -> lib.track(song)?.let { PlaylistRow(i, it) } } }
    val coverColor = rememberCoverColor(if (p.kind == PlaylistKind.User || p.kind == PlaylistKind.ReadOnly) session.coverUrl(rows.firstOrNull()?.track?.albumId, 64) else null)
    val tint = when (p.kind) {
        PlaylistKind.Liked -> Tints.Liked
        PlaylistKind.Library -> Tints.Library
        else -> coverColor ?: Tints.Neutral
    }
    var arranging by rememberSaveable(id) { mutableStateOf(false) }
    val list = rememberLazyListState()
    val reorder = rememberReorder(list, rows, leftMs = 30_000, PlaylistRow::key) // (the server is read before it is told)
    /** A song to the place before another one (null: to the end). */
    fun move(row: PlaylistRow, next: PlaylistRow?) {
        scope.attempt(session) {
            var moved = false
            try {
                moved = session.movePlaylistSong(id, row.copy, next?.copy)
            } finally {
                if (!moved) reorder.undo()
            }
        }
    }
    // which copy plays, when the playlist holds the song more than once and this is the list that plays
    val here = state.context?.let { it.kind == "playlist" && it.id == id } == true
    val playingAt = remember(here, state.queueVersion, state.trackId, p.entries) { if (here) player.placeIn(p.entries) else null }
    JumpToPlaying(list, "playlist", id, rows.size) { song ->
        val row = player.placeIn(p.entries)?.let { at -> rows.indexOfFirst { it.index == at } } ?: rows.indexOfFirst { it.track.id == song }
        row.takeIf { it >= 0 }?.let { it + 1 } // after the hero
    }
    Box(Modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize().testTag("playlist-page"), state = list, contentPadding = PaddingValues(bottom = 32.dp)) {
            item {
                Hero(
                    playlistKind(p), p.name,
                    listOfNotNull(p.owner.takeIf { it.isNotEmpty() }, "${Formats.songs(rows.size)}，${Formats.longDuration(rows.sumOf { it.track.duration })}").joinToString(" · "),
                    "playlist", id, tint,
                    art = { s, shape -> PlaylistCover(id, s, shape) },
                    extra = p.comment,
                    buttons = if (p.isEditable && rows.size > 1) ({
                        RoundButton("sort", "调整顺序", { arranging = !arranging }, Modifier.testTag("arrange"), raised = true, size = 48.dp, on = arranging, checked = arranging)
                    }) else null,
                )
            }
            if (rows.isEmpty()) {
                item { EmptyState("这个歌单还是空的", if (p.isEditable) "在歌曲的菜单里选择“加入歌单”，把歌加进来。" else null, icon = "playlist") }
            }
            itemsIndexed(reorder.shown, key = { _, r -> r.key }) { i, r ->
                val t = r.track
                TrackRow(
                    t, i + 1, true,
                    onClick = { session.contextOf("playlist", id).let { (ctx, songs) -> player.play(ctx, songs, t.id, startIndex = r.index) } },
                    modifier = reorder.row(r, this).entrance(i + 1).padding(horizontal = pageEdge() - 8.dp).testTag("track-row"),
                    playlistId = id, index = r.index, playing = if (state.trackId != t.id) false else playingAt == null || playingAt == r.index,
                    grip = if (arranging && p.isEditable) ({
                        Grip(
                            reorder, r, t.title, Sonus.colors.textMuted,
                            // (the neighbours as they are seen: a row that was let go is at its new place before the list is)
                            up = if (i > 0) ({ reorder.shown.getOrNull(i - 1)?.let { move(r, it) } }) else null,
                            down = if (i < reorder.shown.size - 1) ({ move(r, reorder.shown.getOrNull(i + 2)) }) else null,
                        ) { row, to -> move(row, reorder.shown.getOrNull(to + 1)) }
                    }) else null,
                )
            }
        }
        StatusBarScrim(list)
    }
}

/** A genre (OtherPages.cs:159-171): its albums, and its songs by plays. */
@Composable
fun GenrePage(name: String) {
    val session = LocalSession.current
    val lib by session.libraryState.collectAsState()
    val songs = lib.tracks.filter { it.genre == name }.sortedByDescending { it.playCount }
    val albums = songs.map { it.albumId }.distinct()
    val tint = rememberCoverColor(session.coverUrl(albums.firstOrNull(), 64))
    val list = rememberLazyListState()
    Box(Modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(bottom = 32.dp)) {
            item {
                Hero("流派", name, "${albums.size} 张专辑 · ${Formats.songs(songs.size)}", "genre", name, tint,
                    art = { s, shape -> Cover(session.coverUrl(albums.firstOrNull(), s.px()), s, shape = shape) }, ids = songs.map { it.id })
            }
            item {
                Column(Modifier.padding(top = 12.dp)) {
                    SectionHeader("专辑", Modifier.padding(horizontal = pageEdge()))
                    Spacer(Modifier.height(8.dp))
                    LazyRow(contentPadding = PaddingValues(horizontal = pageEdge()), horizontalArrangement = Arrangement.spacedBy(cardGap())) {
                        items(albums, key = { it }) { CardFor("album", it, cardWidth()) }
                    }
                }
            }
            item { SectionHeader("歌曲", Modifier.padding(horizontal = pageEdge()).padding(top = 20.dp, bottom = 4.dp)) }
            trackItems(songs, "genre", name, covers = true, ids = songs.map { it.id })
        }
        StatusBarScrim(list)
    }
}

/** Text that acts as a link. */
fun Modifier.clickableText(onClick: () -> Unit): Modifier = this.clickable(onClick = onClick)
