package com.creeperux.sonus.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import com.creeperux.sonus.AppGraph
import com.creeperux.sonus.AppState
import com.creeperux.sonus.playback.PlayerStatus
import com.creeperux.sonus.session.MusicSession
import com.creeperux.sonus.session.Toast
import com.creeperux.sonus.ui.components.ConfirmDialog
import com.creeperux.sonus.ui.components.PillButton
import com.creeperux.sonus.ui.icons.KitIcon
import com.creeperux.sonus.ui.screens.AlbumPage
import com.creeperux.sonus.ui.screens.ArtistPage
import com.creeperux.sonus.ui.screens.GenrePage
import com.creeperux.sonus.ui.screens.HomeScreen
import com.creeperux.sonus.ui.screens.LibraryList
import com.creeperux.sonus.ui.screens.LibraryRail
import com.creeperux.sonus.ui.screens.LibraryScreen
import com.creeperux.sonus.ui.screens.LyricsPage
import com.creeperux.sonus.ui.screens.PlaybackBar
import com.creeperux.sonus.ui.screens.PlaylistPage
import com.creeperux.sonus.ui.screens.RightPanel
import com.creeperux.sonus.ui.screens.SearchScreen
import com.creeperux.sonus.ui.screens.SettingsScreen
import com.creeperux.sonus.ui.screens.ShelfPage
import com.creeperux.sonus.ui.screens.SignInScreen
import com.creeperux.sonus.ui.screens.TabletTopBar
import com.creeperux.sonus.ui.theme.OnWindow
import com.creeperux.sonus.ui.theme.Shapes
import com.creeperux.sonus.ui.theme.Sonus
import com.creeperux.sonus.ui.theme.SonusValues
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.launch

/** The app: signing in, connecting, or the music. */
@Composable
fun SonusRoot(graph: AppGraph) {
    val state by graph.state.collectAsState()
    val c = Sonus.colors
    // test tags double as resource ids, so UiAutomator (instrumented tests, adb) finds the same elements
    Box(Modifier.fillMaxSize().background(c.window).semantics { testTagsAsResourceId = true }) {
        SonusRootTransition(state) { s ->
            when (s) {
                AppState.Starting -> Box(Modifier.fillMaxSize())
                is AppState.SignedOut -> SignInScreen(graph, s.message)
                is AppState.Connecting -> Waiting("正在载入音乐库…")
                is AppState.Failed -> Failed(s.message, { graph.connect(s.login) }, graph::signOut)
                is AppState.Ready -> Main(graph, s.session)
            }
        }
    }
}

/**
 * Transitions between root states while rendering each slot from its own target state `s`, so the exiting Connecting
 * slot never recomposes as a second Main while fading out.
 */
@Composable
internal fun SonusRootTransition(state: AppState, content: @Composable (AppState) -> Unit) {
    AnimatedContent(
        targetState = state,
        contentKey = { if (it is AppState.Ready) it.session else it::class },
        transitionSpec = { fadeIn(tween(180)) togetherWith fadeOut(tween(120)) },
        label = "app",
        content = { s -> content(s) },
    )
}

@Composable
private fun Waiting(text: String) {
    val c = Sonus.colors
    Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
        CircularProgressIndicator(color = c.accentMark, strokeWidth = 3.dp, modifier = Modifier.size(36.dp))
        Spacer(Modifier.height(16.dp))
        Text(text, style = Sonus.type.body, color = c.textMuted, modifier = Modifier.testTag("waiting"))
    }
}

@Composable
private fun Failed(message: String, retry: () -> Unit, signOut: () -> Unit) {
    val c = Sonus.colors
    Column(
        Modifier.fillMaxSize().systemBarsPadding().padding(32.dp),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
    ) {
        KitIcon("offline", size = 36.dp, tint = c.textQuiet)
        Spacer(Modifier.height(16.dp))
        Text("无法连接到音乐服务器", style = Sonus.type.section, color = c.text)
        Spacer(Modifier.height(8.dp))
        Text(message, style = Sonus.type.body, color = c.textMuted, textAlign = TextAlign.Center)
        Spacer(Modifier.height(24.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            PillButton("重试", retry, primary = true, icon = "refresh")
            SignOutButton(signOut)
        }
    }
}

/** 退出登录, which asks first (rule W6). [playing]: something sounds on this device, and stops then. */
@Composable
fun SignOutButton(signOut: () -> Unit, modifier: Modifier = Modifier, icon: String? = null, playing: Boolean = false) {
    var asking by remember { mutableStateOf(false) }
    PillButton("退出登录", { asking = true }, modifier, icon = icon)
    if (asking) ConfirmDialog("退出登录？", (if (playing) "音乐会停下。" else "") + "喜欢、歌单和播放记录都在服务器上，再登录就能看到。", "退出登录", { asking = false }, signOut)
}

/** Signed in: the phone's tabs, or the tablet's panels, as wide as the window allows. */
@Composable
private fun Main(graph: AppGraph, session: MusicSession) {
    val nav = remember(session) { Navigator() }
    val toasts = remember { Toasts() }
    val scope = rememberCoroutineScope()
    val reading = LocalAccessibilityManager.current
    fun lasts(t: Toast): (Long) -> Long = { reading?.calculateRecommendedTimeoutMillis(it, containsIcons = t.isError, containsText = true, containsControls = t.actionLabel != null) ?: it }
    LaunchedEffect(session) {
        session.toast.collect { t ->
            if (!t.untilPlaying || graph.playback.state.value.status == PlayerStatus.Error) scope.launch { if (toasts.show(t, lasts(t))) t.action?.invoke() }
        }
    }
    LaunchedEffect(session) { graph.playback.state.collect { if (it.status != PlayerStatus.Error) toasts.playing() } }
    // the daily check found a newer version: said once (the dot on 设置 stays while it waits), by this shell itself and
    // taken as said once it has been on screen: a shell that goes away while saying it (the one fading out as the app
    // connects, as both are composed for a moment) leaves it to the one that stays
    LaunchedEffect(session) {
        graph.updater.announce.filterNotNull().collect { r ->
            val t = Toast("Sonus ${r.displayVersion.substringBefore('-')} 可以更新了", actionLabel = "查看")
            val look = toasts.show(t, lasts(t))
            graph.updater.announced(r)
            if (look) nav.go(Route.Settings)
        }
    }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { scope.launch { session.onActivated() } }
    CompositionLocalProvider(LocalGraph provides graph, LocalSession provides session, LocalPlayer provides graph.playback, LocalNav provides nav, LocalMotion provides rememberMotionEnabled()) {
        BackHandler(nav.canGoBack) { nav.back() }
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val layout = when {
                maxWidth < SonusValues.Size.phoneBelow -> Layout.Phone
                maxWidth < 860.dp -> Layout.TabletNarrow
                maxWidth < 1100.dp -> Layout.Tablet
                else -> Layout.TabletWide
            }
            // where the panel stands beside the page, or there is none, nothing lies over it: Back would close what nobody sees
            LaunchedEffect(layout) { if (layout == Layout.TabletWide || layout == Layout.Phone) nav.panelOver.value = false }
            CompositionLocalProvider(LocalLayout provides layout) {
                if (layout == Layout.Phone) PhoneShell(nav) else TabletShell(nav, layout)
                // above the mini player and the tabs; over the cover while the phone's full player is open, so a message
                // never covers the player's song, position or buttons
                val overPlayer = layout == Layout.Phone && nav.playerOpen.value
                ToastHost(
                    toasts,
                    if (overPlayer) {
                        Modifier.align(Alignment.TopCenter).statusBarsPadding().padding(top = 72.dp, start = 16.dp, end = 16.dp).widthIn(max = 420.dp)
                    } else {
                        Modifier.align(if (layout == Layout.Phone) Alignment.BottomCenter else Alignment.BottomEnd)
                            .navigationBarsPadding()
                            .padding(bottom = if (layout == Layout.Phone) 140.dp else 104.dp, start = 16.dp, end = 16.dp)
                            .widthIn(max = 420.dp)
                    },
                )
            }
        }
    }
}

/** A page by its route. (Those with a colour behind their header, or all over, are [OnWindow].) */
@Composable
fun Page(route: Route) {
    when (route) {
        Route.Home -> OnWindow { HomeScreen() }
        Route.Search -> OnWindow { SearchScreen() }
        Route.Library -> LibraryScreen()
        Route.Settings -> SettingsScreen()
        Route.Lyrics -> OnWindow { LyricsPage() }
        is Route.Album -> OnWindow { AlbumPage(route.id) }
        is Route.Artist -> OnWindow { ArtistPage(route.id) }
        is Route.Playlist -> OnWindow { PlaylistPage(route.id) }
        is Route.Genre -> OnWindow { GenrePage(route.name) }
        is Route.Shelf -> ShelfPage(route.key)
    }
}

/** The phone's tabs: Material 3's NavigationBar, in the Sonus colours (the selected tab on the raised colour). */
@Composable
internal fun PhoneTabs(nav: Navigator) {
    val c = Sonus.colors
    NavigationBar(containerColor = c.window, tonalElevation = 0.dp, modifier = Modifier.height(80.dp + WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding())) {
        Tab.entries.forEach { t ->
            NavigationBarItem(
                selected = nav.tab.value == t,
                onClick = { nav.selectTab(t) },
                icon = { KitIcon(t.icon, size = 20.dp, tint = LocalContentColor.current) },
                label = { Text(t.label, style = Sonus.type.caption) },
                modifier = Modifier.testTag("tab-${t.name}"),
                colors = NavigationBarItemDefaults.colors(
                    selectedIconColor = c.text, selectedTextColor = c.text, indicatorColor = c.raised,
                    unselectedIconColor = c.quietOnWindow, unselectedTextColor = c.quietOnWindow,
                ),
            )
        }
    }
}

/**
 * The tablet, as the Windows window (MainWindow.xaml): a top bar; the library, the page and the right panel side by
 * side, a little apart on the window colour; the playback bar along the bottom. Below 860 dp the library is a rail of
 * covers; below 1100 dp the right panel has no room beside the page and comes over it when it is asked for (rule N1).
 */
@Composable
private fun TabletShell(nav: Navigator, layout: Layout) {
    val c = Sonus.colors
    val panelShape = RoundedCornerShape(Shapes.panel)
    Column(Modifier.fillMaxSize().background(c.window).systemBarsPadding()) {
        OnWindow { TabletTopBar() }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            Row(Modifier.fillMaxSize().padding(horizontal = SonusValues.Space.panelGap), horizontalArrangement = Arrangement.spacedBy(SonusValues.Space.panelGap)) {
                Box(Modifier.width(if (layout == Layout.TabletNarrow) 80.dp else 300.dp).fillMaxHeight().clip(panelShape).background(c.panel)) {
                    if (layout == Layout.TabletNarrow) LibraryRail() else LibraryList(pane = true)
                }
                Box(Modifier.weight(1f).fillMaxHeight().clip(panelShape).background(c.panel)) {
                    PageHost(nav, Modifier.fillMaxSize())
                }
                if (layout == Layout.TabletWide && nav.panelOpen.value) {
                    Box(Modifier.width(340.dp).fillMaxHeight().clip(panelShape).background(c.panel)) { RightPanel() }
                }
            }
            if (layout != Layout.TabletWide) PanelOver(nav)
        }
        OnWindow { PlaybackBar() }
    }
}

/** The right panel over the page, from the right; a tap beside it, or Back, closes it. */
@Composable
private fun BoxScope.PanelOver(nav: Navigator) {
    val c = Sonus.colors
    val open = nav.panelOver.value
    val motion = LocalMotion.current
    val ms = if (motion) Motion.SHEET else 0
    AnimatedVisibility(open, enter = fadeIn(tween(Motion.ENTER)), exit = fadeOut(tween(Motion.EXIT))) {
        Box(Modifier.fillMaxSize().background(c.window.copy(alpha = 0.6f)).clickable(remember { MutableInteractionSource() }, null, onClickLabel = "关闭右侧面板") { nav.panelOver.value = false })
    }
    AnimatedVisibility(
        open, Modifier.align(Alignment.CenterEnd),
        enter = slideInHorizontally(tween(ms, easing = Motion.EaseOut)) { it }, exit = slideOutHorizontally(tween(if (motion) Motion.CLOSE else 0, easing = Motion.EaseIn)) { it },
    ) {
        Box(
            Modifier.padding(end = SonusValues.Space.panelGap).width(340.dp).fillMaxHeight().shadow(16.dp, RoundedCornerShape(Shapes.panel)).clip(RoundedCornerShape(Shapes.panel))
                .background(c.panel).testTag("panel-over"),
        ) { RightPanel() }
    }
}

/** A small round dot: green while the server answers, red when it does not. */
@Composable
fun OnlineDot(online: Boolean) {
    val c = Sonus.colors
    Box(Modifier.size(8.dp).clip(CircleShape).background(if (online) c.good else c.bad))
}

/** Pages put this at their top on the phone (the status bar), nothing on the tablet. */
@Composable
fun Modifier.pageTop(): Modifier = if (LocalLayout.current == Layout.Phone) this.statusBarsPadding() else this

/**
 * On the phone, tinted pages let their header gradient run behind the status bar at scroll 0, then raise an opaque
 * panel strip behind the status bar once scrolled so content never overlaps the clock and system icons.
 */
@Composable
fun BoxScope.StatusBarScrim(listState: LazyListState) {
    if (LocalLayout.current != Layout.Phone) return
    val c = Sonus.colors
    val ramp = with(LocalDensity.current) { 48.dp.toPx() }
    val alpha by remember(listState, ramp) {
        derivedStateOf {
            if (listState.firstVisibleItemIndex > 0) 1f
            else (listState.firstVisibleItemScrollOffset / ramp).coerceIn(0f, 1f)
        }
    }
    if (alpha > 0f) {
        Box(
            Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .windowInsetsTopHeight(WindowInsets.statusBars)
                .background(c.panel.copy(alpha = alpha)),
        )
    }
}
