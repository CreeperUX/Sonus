package com.creeperux.sonus.ui.screens

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.SliderState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.creeperux.sonus.core.Formats
import com.creeperux.sonus.core.LyricLine
import com.creeperux.sonus.core.LyricsParser
import com.creeperux.sonus.core.PlayQueue
import com.creeperux.sonus.core.PlaybackOrder
import com.creeperux.sonus.core.QueueEntry
import com.creeperux.sonus.core.QueueMove
import com.creeperux.sonus.core.Track
import com.creeperux.sonus.playback.PlayerState
import com.creeperux.sonus.playback.PlayerStatus
import com.creeperux.sonus.ui.LocalGraph
import com.creeperux.sonus.ui.Layout
import com.creeperux.sonus.ui.LocalLayout
import com.creeperux.sonus.ui.LocalNav
import com.creeperux.sonus.ui.LocalPlayer
import com.creeperux.sonus.ui.LocalSession
import com.creeperux.sonus.ui.Motion
import com.creeperux.sonus.ui.OnlineDot
import com.creeperux.sonus.ui.PanelView
import com.creeperux.sonus.ui.PlayerView
import com.creeperux.sonus.ui.Route
import com.creeperux.sonus.ui.SwipeableCover
import com.creeperux.sonus.ui.SwipeableMiniTrack
import com.creeperux.sonus.ui.VerticalDragHandler
import com.creeperux.sonus.ui.directionalDrag
import com.creeperux.sonus.ui.rememberTrackSwipe
import com.creeperux.sonus.ui.components.AudioFacts
import com.creeperux.sonus.ui.components.Cover
import com.creeperux.sonus.ui.components.EmptyState
import com.creeperux.sonus.ui.components.Grip
import com.creeperux.sonus.ui.components.PillButton
import com.creeperux.sonus.ui.components.PlayPauseIcon
import com.creeperux.sonus.ui.components.RoundButton
import com.creeperux.sonus.ui.components.TrackMenu
import com.creeperux.sonus.ui.components.pressable
import com.creeperux.sonus.ui.components.px
import com.creeperux.sonus.ui.components.rememberCoverColor
import com.creeperux.sonus.ui.components.rememberReorder
import com.creeperux.sonus.ui.components.shade
import com.creeperux.sonus.ui.components.tints
import com.creeperux.sonus.ui.icons.KitIcon
import com.creeperux.sonus.ui.pressScale
import com.creeperux.sonus.ui.rememberHaptics
import com.creeperux.sonus.ui.theme.Display
import com.creeperux.sonus.ui.theme.OnTint
import com.creeperux.sonus.ui.theme.Shapes
import com.creeperux.sonus.ui.theme.Sonus
import com.creeperux.sonus.ui.theme.SonusValues
import com.creeperux.sonus.ui.theme.Tints
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

// ---------------------------------------------------------------- shared parts

@Composable
private fun currentTrack(): Track? {
    val session = LocalSession.current
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    session.revisionState.collectAsState().value
    return session.lib.track(state.trackId)
}

/**
 * The position slider with the times under it: Material 3's Slider (its dragging, tapping, keyboard and screen reader
 * support), drawn in the Sonus colours with a slim track and a small round thumb, as the Windows bar. While it is
 * dragged it shows where it will go; the song seeks on release.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SeekBar(modifier: Modifier = Modifier, light: Boolean = false) {
    val c = Sonus.colors
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    val position by player.position.collectAsState()
    val duration = state.duration.coerceAtLeast(0.0)
    val range = 0f..(if (duration > 0) duration.toFloat() else 1f)
    val slider = remember(range) { SliderState(0f, 0, range) }
    SideEffect {
        if (!slider.isDragging) slider.value = position.toFloat().coerceIn(range)
    }
    val shown = if (slider.isDragging) slider.value.toDouble() else position.coerceIn(0.0, if (duration > 0) duration else 0.0)
    val text = if (light) Color.White else c.text
    val times = if (light) text.copy(alpha = 0.7f) else c.mutedOnWindow
    // held, it grows under the finger (the thumb and the track), as Spotify's; a light tick when it is taken and let go
    val haptics = rememberHaptics()
    val held = slider.isDragging
    LaunchedEffect(held) { if (held) haptics.dragStart() }
    val thumb by animateDpAsState(if (held) 18.dp else 12.dp, tween(Motion.CONTROL, easing = Motion.EaseOut), label = "thumb")
    val track by animateDpAsState(if (held) 6.dp else 4.dp, tween(Motion.CONTROL, easing = Motion.EaseOut), label = "track")
    val colors = SliderDefaults.colors(
        thumbColor = text, activeTrackColor = if (!light) (if (slider.isDragging) c.progressActive else c.progress) else if (slider.isDragging) OnTint.progressActive else text, inactiveTrackColor = text.copy(alpha = 0.22f),
        disabledThumbColor = text.copy(alpha = 0.3f), disabledActiveTrackColor = text.copy(alpha = 0.3f), disabledInactiveTrackColor = text.copy(alpha = 0.12f),
    )
    Column(modifier) {
        Slider(
            state = slider,
            onValueChange = { slider.value = it },
            onValueChangeFinished = {
                if (held) haptics.dragEnd()
                player.seek(slider.value.toDouble())
            },
            modifier = Modifier.fillMaxWidth().height(24.dp).testTag("seek").semantics {
                contentDescription = "播放进度"
                stateDescription = "${Formats.duration(shown)}，共 ${Formats.duration(duration)}"
            },
            enabled = duration > 0,
            colors = colors,
            thumb = { Box(Modifier.size(thumb).clip(CircleShape).background(if (duration > 0) text else text.copy(alpha = 0.3f))) },
            track = { s: SliderState -> SliderDefaults.Track(s, Modifier.height(track), colors = colors, drawStopIndicator = null, thumbTrackGapSize = 0.dp) },
        )
        Row {
            Text(Formats.duration(shown), style = Sonus.type.numbers, color = times, modifier = Modifier.testTag("position"))
            Spacer(Modifier.weight(1f))
            Text(Formats.duration(duration), style = Sonus.type.numbers, color = times)
        }
    }
}

/** Shuffle, previous, play (a white circle, as the Windows bar), next, repeat. */
@Composable
fun Controls(big: Boolean, modifier: Modifier = Modifier, light: Boolean = false) {
    val c = Sonus.colors
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    val shuffled = PlayQueue.shuffled(state.order)
    val repeat = state.order == PlaybackOrder.RepeatPlaylist || state.order == PlaybackOrder.RepeatTrack
    val fg = if (light) Color.White else c.text
    val lit = if (light) OnTint.accentText else c.accentText // a mode that is on
    val small = SonusValues.Size.minTarget
    val playSize = if (big) 68.dp else small
    val haptics = rememberHaptics()
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = if (big) Arrangement.SpaceBetween else Arrangement.spacedBy(12.dp)) {
        RoundButton("shuffle", "随机", { player.setOrder(if (shuffled) PlaybackOrder.Default else PlaybackOrder.ShuffleTracks) }, on = shuffled, checked = shuffled, state = if (shuffled) Formats.order(state.order) else null, tint = if (shuffled) lit else fg, size = if (big) 48.dp else small)
        RoundButton("skip-previous", "上一首", player::previous, tint = fg, size = if (big) 56.dp else small, iconSize = if (big) 26.dp else 18.dp)
        Box(
            Modifier.size(playSize).clip(CircleShape).background(if (light) Color.White else c.playButton)
                .pressable({ haptics.tap(); player.togglePlay() }, playLabel(state)).testTag("play-pause"),
            contentAlignment = Alignment.Center,
        ) {
            val ink = if (light) OnTint.onPlay else c.onPlayButton
            if (state.status == PlayerStatus.Error) KitIcon("refresh", size = playSize * 0.38f, tint = ink) else PlayPauseIcon(state.isActive, playSize * 0.38f, ink)
        }
        RoundButton("skip-next", "下一首", player::next, tint = fg, size = if (big) 56.dp else small, iconSize = if (big) 26.dp else 18.dp)
        RoundButton(
            if (state.order == PlaybackOrder.RepeatTrack) "repeat-one" else "repeat",
            "循环",
            {
                player.setOrder(
                    when (state.order) {
                        PlaybackOrder.RepeatPlaylist -> PlaybackOrder.RepeatTrack
                        PlaybackOrder.RepeatTrack -> PlaybackOrder.Default
                        else -> PlaybackOrder.RepeatPlaylist
                    },
                )
            },
            on = repeat, checked = repeat, state = if (repeat) Formats.order(state.order) else null, tint = if (repeat) lit else fg, size = if (big) 48.dp else small,
        )
    }
}

/** What the play button does now: after an error it tries again (rule T8). */
private fun playLabel(state: PlayerState) = if (state.status == PlayerStatus.Error) "重试" else if (state.isActive) "暂停" else "播放"

@Composable
private fun Heart(t: Track, light: Boolean = false, muted: Color = Sonus.colors.textMuted) {
    val c = Sonus.colors
    val session = LocalSession.current
    val scope = rememberCoroutineScope()
    val haptics = rememberHaptics()
    val scale = remember { Animatable(1f) }
    RoundButton(
        if (t.liked) "heart-filled" else "heart", "喜欢",
        {
            val liking = !t.liked
            haptics.toggle(liking)
            if (liking) {
                scope.launch {
                    scale.animateTo(1.28f, tween(110, easing = Motion.EaseOut))
                    scale.animateTo(1f, spring(dampingRatio = 0.45f, stiffness = Spring.StiffnessMedium))
                }
            }
            scope.launch { session.setLiked(t.id, liking) }
        },
        Modifier.graphicsLayer { scaleX = scale.value; scaleY = scale.value }.testTag("like"), checked = t.liked,
        tint = if (t.liked) (if (light) OnTint.accentMark else c.accentMark) else if (light) Color.White.copy(alpha = 0.8f) else muted,
    )
}

// ---------------------------------------------------------------- the phone

/** The bar above the phone's tabs: the song, play/pause, and a thin line of progress. Tapping it opens the player,
 *  dragging up opens it with the finger, and swiping left or right skips between songs. */
@Composable
fun MiniPlayer(
    open: () -> Unit,
    modifier: Modifier = Modifier,
    coverModifier: Modifier = Modifier,
    verticalDrag: VerticalDragHandler? = null,
) {
    val c = Sonus.colors
    val session = LocalSession.current
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    val position by player.position.collectAsState()
    val t = currentTrack() ?: return
    val tint = rememberCoverColor(session.trackCoverUrl(t, 64))
    val back by animateColorAsState(tint?.let { if (c.isDark) lerp(c.raised, it.shade(0.35f), 0.7f) else lerp(c.raised, it, 0.18f) } ?: c.raised, tween(Motion.TINT), label = "mini")
    val haptics = rememberHaptics()
    val source = remember { MutableInteractionSource() }
    val swipe = rememberTrackSwipe()
    Box(
        modifier
            .fillMaxWidth()
            .background(c.panel)
            .directionalDrag(key = "mini-player", vertical = verticalDrag, horizontal = swipe)
            .padding(horizontal = 8.dp, vertical = 6.dp),
    ) {
        Column(
            Modifier.fillMaxWidth().pressScale(source, pressed = 0.98f).clip(RoundedCornerShape(Shapes.panel)).background(back)
                .clickable(interactionSource = source, indication = null, onClick = open).testTag("mini-player"),
        ) {
            Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
                SwipeableMiniTrack(t, swipe, coverModifier, Modifier.weight(1f))
                Heart(t)
                Box(
                    Modifier.size(44.dp).clip(CircleShape).pressable({ haptics.tap(); player.togglePlay() }, playLabel(state)).testTag("mini-play"),
                    contentAlignment = Alignment.Center,
                ) { if (state.status == PlayerStatus.Error) KitIcon("refresh", size = 20.dp, tint = c.text) else PlayPauseIcon(state.isActive, 20.dp, c.text) }
            }
            val d = state.duration
            val f = if (d > 0) (position / d).toFloat().coerceIn(0f, 1f) else 0f
            Box(Modifier.fillMaxWidth().padding(horizontal = 8.dp).height(2.dp).clip(RoundedCornerShape(1.dp)).background(c.text.copy(alpha = 0.15f))) {
                Box(Modifier.fillMaxWidth(f).fillMaxHeight().background(c.text))
            }
            ElsewhereStrip(Modifier.padding(top = 6.dp)) // while another device plays, as Spotify's
        }
    }
}

/**
 * The phone's player, full screen over the app: the cover large (or the lyrics, or the queue), the song, the position
 * and the controls, on the cover's colour.
 */
@Composable
fun FullPlayer(
    dragModifier: Modifier = Modifier,
    verticalDrag: VerticalDragHandler? = null,
    coverModifier: Modifier = Modifier,
) {
    val c = Sonus.colors
    val session = LocalSession.current
    val nav = LocalNav.current
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    val t = currentTrack()
    val tint = rememberCoverColor(t?.let { session.trackCoverUrl(it, 64) })
    val top by animateColorAsState(tint?.let { lerp(OnTint.panel, it, 0.85f) } ?: OnTint.raised, tween(Motion.TINT), label = "top")
    val view = nav.playerView.value
    var menu by remember { mutableStateOf(false) }
    val pad = Modifier.padding(horizontal = 24.dp)
    Column(
        Modifier
            .fillMaxSize()
            .background(Brush.verticalGradient(0f to top, 0.6f to top.shade(0.55f), 1f to OnTint.window))
            .clickable(enabled = false) {}
            .statusBarsPadding()
            .navigationBarsPadding()
            .testTag("full-player"),
    ) {
        Row(Modifier.fillMaxWidth().then(pad).then(dragModifier).padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            RoundButton("chevron-down", "收起", { nav.playerOpen.value = false }, tint = Color.White)
            Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
                if (rememberLink()?.where != null) WhereLine(light = true) else Text("正在播放", style = Sonus.type.caption, color = Color.White.copy(alpha = 0.7f))
                Text(state.context?.label.orEmpty(), style = Sonus.type.cardTitle, color = Color.White, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            Box {
                RoundButton("more-vertical", "更多", { menu = true }, tint = Color.White)
                if (t != null) TrackMenu(t, menu, { menu = false })
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth().padding(vertical = 16.dp), contentAlignment = Alignment.Center) {
            when (view) {
                // edge-to-edge so adjacent covers slide cleanly from the screen edges; vertical drag shares one pointerInput
                PlayerView.Cover -> SwipeableCover(
                    track = t,
                    modifier = Modifier.fillMaxSize(),
                    coverModifier = coverModifier,
                    verticalDrag = verticalDrag,
                    horizontalInset = 24.dp,
                    pageGap = 20.dp,
                    shadowElevation = 28.dp,
                    clip = false,
                    tag = "player-cover",
                )
                PlayerView.Lyrics -> if (t != null) LyricsView(t, LyricsStyle.Full, pad, light = true)
                PlayerView.Queue -> QueueView(pad, light = true)
            }
        }
        if (t != null) {
            Row(pad, verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(t.title, style = Sonus.type.nowPlaying, color = Color.White, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.clickable { nav.go(Route.Album(t.albumId)) }.testTag("now-title"))
                    Text(t.artist, style = Sonus.type.body, color = Color.White.copy(alpha = 0.7f), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.clickable { nav.go(Route.Artist(t.artistId)) })
                    state.qualityBadge?.let { badge ->
                        Spacer(Modifier.height(6.dp))
                        QualityBadge(badge, state.qualityIsLossless, light = true)
                    }
                }
                Heart(t, light = true)
            }
            if (state.status == PlayerStatus.Error) Text(state.error.orEmpty(), style = Sonus.type.caption, color = OnTint.bad, modifier = pad.padding(top = 6.dp))
        }
        Spacer(Modifier.height(12.dp))
        SeekBar(pad, light = true)
        Spacer(Modifier.height(8.dp))
        Controls(big = true, Modifier.fillMaxWidth().then(pad), light = true)
        Row(Modifier.fillMaxWidth().then(pad).padding(vertical = 12.dp), horizontalArrangement = Arrangement.SpaceBetween) {
            RoundButton("lyrics", "歌词", { nav.playerView.value = if (view == PlayerView.Lyrics) PlayerView.Cover else PlayerView.Lyrics }, Modifier.testTag("show-lyrics"), checked = view == PlayerView.Lyrics, on = view == PlayerView.Lyrics, tint = if (view == PlayerView.Lyrics) OnTint.accentText else Color.White)
            DevicesButton(light = true)
            RoundButton("queue", "播放队列", { nav.playerView.value = if (view == PlayerView.Queue) PlayerView.Cover else PlayerView.Queue }, Modifier.testTag("show-queue"), checked = view == PlayerView.Queue, on = view == PlayerView.Queue, tint = if (view == PlayerView.Queue) OnTint.accentText else Color.White)
        }
    }
}

// ---------------------------------------------------------------- lyrics

enum class LyricsStyle { Card, Full }

/**
 * Lyrics that follow the song (LyricsParser): the line playing is bright and kept in view, sung lines dimmer, lines to
 * come dimmer still; tapping a synced line plays from there. A positive offset in the server's lyrics shows them sooner
 * (SubsonicClient.lyrics). Lyrics without times are shown as text. Somebody who scrolls is reading elsewhere: the lyrics
 * stay there until five seconds after (rule L8); a tap on a line follows again at once.
 */
@Composable
fun LyricsView(t: Track, style: LyricsStyle, modifier: Modifier = Modifier, light: Boolean = false) {
    val c = Sonus.colors
    val session = LocalSession.current
    val player = LocalPlayer.current
    val position by player.position.collectAsState()
    var again by remember(t.id) { mutableIntStateOf(0) }
    val asked by produceState<Result<List<LyricLine>>?>(null, t.id, again) {
        value = null
        value = try {
            Result.success(session.lyrics(t).orEmpty())
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Result.failure(e)
        }
    }
    val answer = asked
    val fg = if (light) Color.White else c.text
    val ink = !light && !c.isDark // dark on light, where less of it than of white on dark is still to be read
    if (answer == null) {
        Box(modifier.fillMaxSize())
        return
    }
    val list = answer.getOrNull()
    if (list == null) { // the server could not be asked: that is no song without lyrics (rule L4)
        Column(modifier.fillMaxSize().testTag("lyrics-failed"), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
            Text("歌词载入失败", style = Sonus.type.body, color = fg.copy(alpha = 0.8f))
            Spacer(Modifier.height(10.dp))
            PillButton("重试", { again++ }, icon = "refresh")
        }
        return
    }
    if (list.isEmpty()) {
        Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Text("这首歌没有歌词", style = Sonus.type.body, color = fg.copy(alpha = if (ink) 0.7f else 0.6f), modifier = Modifier.testTag("no-lyrics"))
        }
        return
    }
    val now = LyricsParser.currentLine(list, position)
    val listState = rememberLazyListState()
    val following = rememberFollowing(listState)
    BoxWithConstraints(modifier.fillMaxSize()) {
        val lead = if (style == LyricsStyle.Full) maxHeight / 3 else 24.dp
        LaunchedEffect(now, following.on) {
            if (now >= 0 && following.on) following.scroll { listState.animateScrollToItem(now) }
        }
        val textStyle = if (style == LyricsStyle.Full) Sonus.type.lyric else TextStyle(fontWeight = FontWeight.Bold, fontSize = 16.sp, lineHeight = 22.sp)
        LazyColumn(Modifier.fillMaxSize().testTag("lyrics"), state = listState, contentPadding = PaddingValues(top = lead, bottom = maxHeight)) {
            itemsIndexed(list) { i, line ->
                val alpha = when {
                    now < 0 && line.time == null -> 0.9f
                    i == now -> 1f
                    style == LyricsStyle.Card -> if (ink) 0.55f else 0.45f
                    i < now -> if (ink) 0.68f else 0.6f
                    else -> if (ink) 0.52f else 0.38f
                }
                val a by animateFloatAsState(alpha, tween(250), label = "line")
                val s by animateFloatAsState(if (i == now || style == LyricsStyle.Card) 1f else 0.94f, tween(250), label = "scale")
                Text(
                    line.text.ifEmpty { "♪" },
                    style = textStyle,
                    color = fg.copy(alpha = a),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = if (style == LyricsStyle.Full) 8.dp else 4.dp)
                        .graphicsLayer { scaleX = s; scaleY = s; transformOrigin = TransformOrigin(0f, 0.5f) }
                        .then(if (line.time != null) Modifier.clickable { following.on = true; player.seek(line.time!!) } else Modifier)
                        .then(if (i == now) Modifier.testTag("lyric-now") else Modifier),
                )
            }
        }
    }
}

/** Whether a list goes along with the song: not while somebody scrolls it, nor for [HOLD_MS] after (rule L8). */
@Stable
private class Following {
    var on by mutableStateOf(true)
    var own = false // the scrolling is the list's own, going along

    suspend fun scroll(work: suspend () -> Unit) {
        own = true
        try {
            work()
        } catch (e: CancellationException) {
            if (currentCoroutineContext().isActive) on = false // a finger took the list over while it moved
            throw e
        } finally {
            own = false
        }
    }

    companion object {
        const val HOLD_MS = 5_000L
    }
}

@Composable
private fun rememberFollowing(list: LazyListState): Following {
    val following = remember(list) { Following() }
    LaunchedEffect(list) {
        // a finger, a mouse wheel, a screen reader: any scrolling that is not the list's own
        snapshotFlow { list.isScrollInProgress }.collectLatest { moving ->
            if (moving && !following.own) following.on = false
            if (!moving && !following.on) {
                delay(Following.HOLD_MS)
                following.on = true
            }
        }
    }
    return following
}

/** The tablet's lyrics page: full height, on the cover's colour (OtherPages.cs:189-266), in the light theme as light as any page. */
@Composable
fun LyricsPage() {
    val session = LocalSession.current
    val t = currentTrack()
    val tint = rememberCoverColor(t?.let { session.trackCoverUrl(it, 64) })
    val c = Sonus.colors
    val back = if (c.isDark) (tint?.let { lerp(c.panel, it, 0.7f) } ?: c.raised).let { listOf(it, it.shade(0.4f)) }
    else tints(tint ?: Tints.Neutral, c).toList()
    Box(Modifier.fillMaxSize().background(Brush.verticalGradient(back)).padding(horizontal = 48.dp)) {
        if (t == null) EmptyState("还没有播放任何歌曲", "点任意歌曲开始播放。")
        else LyricsView(t, LyricsStyle.Full, light = c.isDark)
    }
}

// ---------------------------------------------------------------- the queue

/** A row of the queue that can be moved about, or the line between the songs queued by hand and the list's. */
private sealed interface QueueItem {
    val key: String

    data class Song(val entry: QueueEntry) : QueueItem {
        override val key: String get() = entry.id
    }

    data object Line : QueueItem {
        override val key: String get() = "line"
    }
}

/**
 * The queue (rules Q1 and Q2): 正在播放, then the songs queued by hand (接下来播放) and what follows in the list (接下来：…, at
 * most 100), each section with 清除. A tap plays a row, its ✕ removes it, its grip drags it to another place, into the other
 * section too, and a long press opens its menu.
 */
@Composable
fun QueueView(modifier: Modifier = Modifier, light: Boolean = false) {
    val c = Sonus.colors
    val session = LocalSession.current
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    session.revisionState.collectAsState().value
    val fg = if (light) Color.White else c.text
    val muted = fg.copy(alpha = 0.65f)
    val entries = remember(state.queueVersion, state.trackId) { player.queueEntries }
    val rows = remember(entries) {
        entries.filter { it.manual }.map(QueueItem::Song) + QueueItem.Line + entries.filter { !it.manual }.take(QUEUE_SHOWN).map(QueueItem::Song)
    }
    val current = session.lib.track(state.trackId)
    val list = rememberLazyListState()
    val reorder = rememberReorder(list, rows, key = QueueItem::key)
    fun move(id: String, step: Int) {
        QueueMove.by(player.queueEntries, id, step)?.let(player::queueMove)
    }
    LazyColumn(modifier.fillMaxSize().testTag("queue"), state = list) {
        item("playing") {
            Heading("正在播放", fg)
            if (current == null) Text("队列里没有歌曲", style = Sonus.type.body, color = muted, modifier = Modifier.padding(vertical = 8.dp))
            else QueueRow(current, null, if (light) OnTint.accentText else c.accentText, muted)
        }
        val shown = reorder.shown
        if (shown.firstOrNull() !is QueueItem.Line) {
            item("by-hand") { Heading("接下来播放", fg, "清除") { player.queueClear(manual = true) } }
        }
        items(shown, key = { it.key }) { row ->
            when (row) {
                // (while a row is dragged the line stays, for it to be dragged back over)
                QueueItem.Line -> Box(reorder.row(row, this)) {
                    if (shown.last() != QueueItem.Line || reorder.dragged != null) Heading("接下来：${state.context?.label.orEmpty()}", fg, "清除") { player.queueClear(manual = false) }
                }
                is QueueItem.Song -> session.lib.track(row.entry.trackId)?.let { t ->
                    val id = row.entry.id
                    val last = !row.entry.manual && id == entries.last().id
                    QueueRow(t, row.entry, fg, muted, reorder.row(row, this)) {
                        Grip(
                            reorder, row, t.title, muted,
                            up = if (row != shown.first()) ({ move(id, -1) }) else null, down = if (!last) ({ move(id, 1) }) else null,
                        ) { dropped, to -> QueueMove.of(player.queueEntries, dropped.key, to)?.let(player::queueMove) }
                    }
                }
            }
        }
    }
}

private const val QUEUE_SHOWN = 100

@Composable
private fun Heading(text: String, fg: Color, action: String? = null, onAction: (() -> Unit)? = null) {
    Row(Modifier.fillMaxWidth().padding(top = 16.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(text, style = Sonus.type.panelHeading, color = fg, modifier = Modifier.weight(1f).semantics { heading() }, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (action != null && onAction != null) Text(action, style = Sonus.type.bodySmall, color = fg.copy(alpha = 0.65f), modifier = Modifier.clip(RoundedCornerShape(6.dp)).clickable(onClick = onAction).padding(6.dp))
    }
}

/** [entry]: it waits in the queue; null: the song that plays. */
@Composable
private fun QueueRow(t: Track, entry: QueueEntry?, fg: Color, muted: Color, modifier: Modifier = Modifier, grip: (@Composable () -> Unit)? = null) {
    val session = LocalSession.current
    val player = LocalPlayer.current
    val haptics = rememberHaptics()
    var menu by remember { mutableStateOf(false) }
    Row(
        modifier.fillMaxWidth().heightIn(min = SonusValues.Size.queueRow).clip(RoundedCornerShape(Shapes.row))
            .combinedClickable(onClick = { entry?.let { player.queueJump(it.id) } }, onLongClick = { haptics.longPress(); menu = true }, onLongClickLabel = "更多")
            .padding(vertical = 4.dp).testTag("queue-row"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        TrackMenu(t, menu, { menu = false }, entry = entry)
        Cover(session.trackCoverUrl(t, 40.dp.px()), 40.dp)
        Spacer(Modifier.width(10.dp))
        Column(Modifier.weight(1f).padding(vertical = 2.dp)) {
            Text(t.title, style = Sonus.type.body, color = fg, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(t.artist, style = Sonus.type.caption, color = muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        if (entry != null) RoundButton("close", "从队列中移除", { player.queueRemove(listOf(entry.id)) }, iconSize = 13.dp, tint = muted)
        grip?.invoke()
    }
}

// ---------------------------------------------------------------- the tablet

/** The tablet's top bar (MainWindow.xaml:8-57): the app, home and search in the middle, the server, settings, the panel. */
@Composable
fun TabletTopBar() {
    val c = Sonus.colors
    val session = LocalSession.current
    val nav = LocalNav.current
    val scope = rememberCoroutineScope()
    val online by session.online.collectAsState()
    val server by session.serverInfo.collectAsState()
    // the search in the middle; where there is less room, more of it for the end: the server's name, settings, the panel
    val wide = LocalLayout.current == Layout.TabletWide
    Row(Modifier.fillMaxWidth().height(SonusValues.Size.topBar).padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
            KitIcon("waveform", size = 18.dp, tint = c.accentMark)
            Spacer(Modifier.width(8.dp))
            Text("Sonus", style = TextStyle(fontFamily = Display, fontWeight = FontWeight.Bold, fontSize = 18.sp), color = c.text)
        }
        RoundButton("home", "首页", { nav.go(Route.Home) }, raised = true, size = 48.dp)
        Spacer(Modifier.width(8.dp))
        SearchField(Modifier.widthIn(max = 480.dp).weight(if (wide) 2f else 1.6f))
        Row(Modifier.weight(if (wide) 1f else 1.6f).padding(start = 8.dp), horizontalArrangement = Arrangement.End, verticalAlignment = Alignment.CenterVertically) {
            Row(
                Modifier.weight(1f, fill = false).clip(RoundedCornerShape(16.dp)).background(c.raised).pressable({ if (!online) scope.launch { session.goOnline() } }).padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OnlineDot(online)
                Spacer(Modifier.width(8.dp))
                Text(if (online) server.name else "未连接到服务器", style = Sonus.type.caption, color = c.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            Spacer(Modifier.width(4.dp))
            val update by LocalGraph.current.updater.available.collectAsState()
            RoundButton("settings", if (update != null) "设置（有新版本）" else "设置", { nav.go(Route.Settings) }, badge = update != null)
            val layout = LocalLayout.current
            val open = nav.panelShown(layout)
            RoundButton("panel-right", "右侧面板", { nav.togglePanel(layout) }, Modifier.testTag("panel-button"), on = open, checked = open)
        }
    }
}

@Composable
private fun QualityBadge(text: String, lossless: Boolean, light: Boolean = false, modifier: Modifier = Modifier) {
    val c = Sonus.colors
    val fg = when {
        lossless && light -> OnTint.accentText
        lossless -> c.accentText
        light -> Color.White.copy(alpha = 0.85f)
        else -> c.textMuted
    }
    val bg = when {
        light -> Color.White.copy(alpha = 0.12f)
        else -> c.raised
    }
    val border = when {
        lossless -> c.accent.copy(alpha = 0.55f)
        light -> Color.White.copy(alpha = 0.2f)
        else -> c.divider
    }
    Box(
        modifier
            .clip(RoundedCornerShape(4.dp))
            .background(bg)
            .border(BorderStroke(1.dp, border), RoundedCornerShape(4.dp))
            .padding(horizontal = 6.dp, vertical = 2.dp)
            .testTag("quality-badge"),
    ) {
        Text(text, style = Sonus.type.caption.copy(fontSize = 11.sp, fontWeight = FontWeight.SemiBold), color = fg, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** The tablet's playback bar (PlaybackBar.cs): the song on the left, the controls and position in the middle, the
 *  lyrics and queue toggles on the right. */
@Composable
fun PlaybackBar() {
    val c = Sonus.colors
    val session = LocalSession.current
    val nav = LocalNav.current
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    val t = currentTrack()
    val link = rememberLink()
    val hasWhere = link != null && link.where != null && link.session.activeDevice?.takeIf { it != link.id && link.session.current != null } == null
    Column(Modifier.fillMaxWidth()) {
        // (higher with a large font: the times are under the position)
        Row(Modifier.fillMaxWidth().heightIn(min = SonusValues.Size.playbackBar).padding(horizontal = 16.dp).testTag("playback-bar"), verticalAlignment = Alignment.CenterVertically) {
            Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                if (t != null) {
                    Cover(session.trackCoverUrl(t, 56.dp.px()), 56.dp, follows = true)
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f, fill = false)) {
                        Text(t.title, style = Sonus.type.cardTitle, color = c.text, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.clickable { nav.go(Route.Album(t.albumId)) })
                        Text(t.artist, style = Sonus.type.caption, color = c.mutedOnWindow, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.clickable { nav.go(Route.Artist(t.artistId)) })
                        if (hasWhere) {
                            WhereLine(besideStrip = true)
                        } else {
                            state.qualityBadge?.let { badge ->
                                Spacer(Modifier.height(3.dp))
                                QualityBadge(badge, state.qualityIsLossless)
                            }
                        }
                    }
                    Heart(t, muted = c.mutedOnWindow)
                }
            }
            Column(Modifier.weight(2f).widthIn(max = 720.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                Controls(big = false)
                SeekBar(Modifier.fillMaxWidth().widthIn(max = 720.dp))
            }
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.End, verticalAlignment = Alignment.CenterVertically) {
                DevicesButton()
                val lyricsOn = nav.current == Route.Lyrics
                RoundButton("lyrics", "歌词", { if (lyricsOn) nav.back() else nav.go(Route.Lyrics) }, on = lyricsOn, checked = lyricsOn)
                val layout = LocalLayout.current
                val queueOn = nav.panelShown(layout) && nav.panel.value == PanelView.Queue
                RoundButton("queue", "播放队列", { nav.toggleQueue(layout) }, Modifier.testTag("queue-button"), on = queueOn, checked = queueOn)
            }
        }
        // while another device plays, the strip under the bar (as the Windows bar's, Spotify's)
        ElsewhereStrip(Modifier.padding(start = 8.dp, end = 8.dp, bottom = 6.dp).clip(RoundedCornerShape(4.dp)))
    }
}

/** The tablet's right panel: what plays (with lyrics, the audio, the artist, what comes next), or the queue. */
@Composable
fun RightPanel() {
    val nav = LocalNav.current
    if (nav.panel.value == PanelView.Queue) {
        Column(Modifier.fillMaxSize().padding(horizontal = 16.dp)) {
            Row(Modifier.fillMaxWidth().padding(top = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                Text("播放队列", style = Sonus.type.panelHeading, color = Sonus.colors.text, modifier = Modifier.weight(1f))
                val layout = LocalLayout.current
                RoundButton("close", "关闭", { nav.toggleQueue(layout) }, iconSize = 14.dp)
            }
            QueueView()
        }
    } else {
        NowPlayingPanel()
    }
}

@Composable
private fun NowPlayingPanel() {
    val c = Sonus.colors
    val session = LocalSession.current
    val nav = LocalNav.current
    val player = LocalPlayer.current
    val state by player.state.collectAsState()
    val t = currentTrack()
    if (t == null) {
        EmptyState("还没有播放任何歌曲", "点任意歌曲开始播放。")
        return
    }
    val nextId = remember(state.queueVersion, state.trackId) { player.queueEntries.firstOrNull()?.trackId }
    val next = session.lib.track(nextId)
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(state.context?.label?.ifEmpty { null } ?: "正在播放", style = Sonus.type.panelHeading, color = c.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
        WhereLine()
        SwipeableCover(
            track = t,
            modifier = Modifier.fillMaxWidth().aspectRatio(1f),
            verticalDrag = null,
            pageGap = 12.dp,
            clip = true,
            tag = "panel-cover",
        )
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(t.title, style = Sonus.type.nowPlaying, color = c.text, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.clickable { nav.go(Route.Album(t.albumId)) })
                Text(t.artist, style = Sonus.type.body, color = c.textMuted, maxLines = 1, modifier = Modifier.clickable { nav.go(Route.Artist(t.artistId)) })
            }
            Heart(t)
        }
        PanelCard("歌词", action = "全屏查看歌词", onAction = { nav.go(Route.Lyrics) }) {
            Box(Modifier.fillMaxWidth().height(170.dp)) { LyricsView(t, LyricsStyle.Card) }
        }
        PanelCard("音频信息") { AudioFacts(t) }
        session.lib.artist(t.artistId)?.let { ar ->
            PanelCard("关于艺人") {
                Row(Modifier.clickable { nav.go(Route.Artist(ar.id)) }, verticalAlignment = Alignment.CenterVertically) {
                    Cover(session.coverUrl(ar.albumIds.firstOrNull(), 56.dp.px()), 56.dp, shape = CircleShape, placeholder = "artist")
                    Spacer(Modifier.width(12.dp))
                    Column {
                        Text(ar.name, style = Sonus.type.cardTitle, color = c.text)
                        Text("${ar.albumIds.size} 张专辑", style = Sonus.type.caption, color = c.textMuted)
                    }
                }
            }
        }
        if (next != null) {
            PanelCard("接下来播放", action = "打开播放队列", onAction = { nav.panel.value = PanelView.Queue }) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Cover(session.trackCoverUrl(next, 44.dp.px()), 44.dp)
                    Spacer(Modifier.width(12.dp))
                    Column {
                        Text(next.title, style = Sonus.type.cardTitle, color = c.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(next.artist, style = Sonus.type.caption, color = c.textMuted, maxLines = 1)
                    }
                }
            }
        }
    }
}

@Composable
private fun PanelCard(title: String, action: String? = null, onAction: (() -> Unit)? = null, content: @Composable () -> Unit) {
    val c = Sonus.colors
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(Shapes.panel)).background(c.raised).padding(16.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(title, style = Sonus.type.panelHeading, color = c.text, modifier = Modifier.weight(1f))
            if (action != null && onAction != null) Text(action, style = Sonus.type.caption, color = c.textMuted, modifier = Modifier.clickable(onClick = onAction))
        }
        Spacer(Modifier.height(10.dp))
        content()
    }
}
