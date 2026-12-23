package com.creeperux.sonus.ui

import androidx.compose.runtime.Stable
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.staticCompositionLocalOf
import com.creeperux.sonus.AppGraph
import com.creeperux.sonus.playback.LocalPlayback
import com.creeperux.sonus.session.MusicSession

/** The pages, as the Windows app's routes (home, album:id, playlist:id, artist:id, search:q, genre:g, shelf:x …). */
sealed interface Route {
    data object Home : Route
    data object Search : Route
    data object Library : Route
    data object Settings : Route
    data object Lyrics : Route
    data class Album(val id: String) : Route
    data class Artist(val id: String) : Route
    data class Playlist(val id: String) : Route
    data class Genre(val name: String) : Route
    data class Shelf(val key: String) : Route
}

enum class Tab(val label: String, val icon: String, val root: Route) {
    Home("首页", "home", Route.Home),
    Search("搜索", "search", Route.Search),
    Library("音乐库", "library", Route.Library),
}

/**
 * Where the user is: one stack of pages per tab (the phone's bottom bar), or one stack (the tablet, which has the
 * library beside the page). Back pops the stack; tapping the tab again goes back to its first page.
 */
@Stable
class Navigator {
    val tab = mutableStateOf(Tab.Home)
    private val stacks = Tab.entries.associateWith { mutableStateListOf(it.root) }

    /** The full-screen player (phone), and what it shows below the controls. */
    val playerOpen = mutableStateOf(false)
    val playerView = mutableStateOf(PlayerView.Cover)

    /** The tablet's right panel: what plays, or the queue. From 1100 dp it stands beside the page ([panelOpen]); narrower,
     *  where there is no room for it, it comes over the page when it is asked for ([panelOver]), which is not remembered:
     *  a window made narrow and wide again is as it was (rules N1 and N4). */
    val panel = mutableStateOf(PanelView.NowPlaying)
    val panelOpen = mutableStateOf(true)
    val panelOver = mutableStateOf(false)

    fun panelShown(layout: Layout): Boolean = if (layout == Layout.TabletWide) panelOpen.value else panelOver.value

    /** 右侧面板. */
    fun togglePanel(layout: Layout) = showPanel(layout, !panelShown(layout))

    /** 播放队列: the panel with the queue; again, back to what plays (beside the page), or closed (over it). */
    fun toggleQueue(layout: Layout) {
        if (panelShown(layout) && panel.value == PanelView.Queue) {
            panel.value = PanelView.NowPlaying
            if (layout != Layout.TabletWide) panelOver.value = false
            return
        }
        panel.value = PanelView.Queue
        showPanel(layout, true)
    }

    private fun showPanel(layout: Layout, on: Boolean) {
        (if (layout == Layout.TabletWide) panelOpen else panelOver).value = on
    }

    /** What is typed in the search field. */
    val query = mutableStateOf("")

    val stack: List<Route> get() = stacks.getValue(tab.value)
    val current: Route get() = stack.last()

    /** How the page on screen was reached: it slides in from the side it came from (Shell's page transitions). */
    val move = mutableStateOf(Move.Tab)

    fun go(route: Route) {
        playerOpen.value = false
        panelOver.value = false
        val s = stacks.getValue(tab.value)
        if (route == Route.Search || route == Route.Library || route == Route.Home) {
            selectTab(Tab.entries.first { it.root == route })
            return
        }
        if (s.last() != route) {
            move.value = Move.Forward
            s.add(route)
        }
    }

    fun selectTab(t: Tab) {
        panelOver.value = false
        move.value = if (tab.value == t) Move.Back else Move.Tab
        if (tab.value == t) {
            val s = stacks.getValue(t)
            while (s.size > 1) s.removeAt(s.lastIndex)
        }
        tab.value = t
    }

    /** False when there is nowhere to go back to (the system then leaves the app). */
    fun back(): Boolean {
        if (playerOpen.value) {
            if (playerView.value != PlayerView.Cover) playerView.value = PlayerView.Cover else playerOpen.value = false
            return true
        }
        if (panelOver.value) {
            panelOver.value = false
            return true
        }
        val s = stacks.getValue(tab.value)
        if (s.size > 1) {
            move.value = Move.Back
            s.removeAt(s.lastIndex)
            return true
        }
        if (tab.value != Tab.Home) {
            move.value = Move.Tab
            tab.value = Tab.Home
            return true
        }
        return false
    }

    /** Where a back would go: to a page (true), or (closing the player, leaving the app …) somewhere else. */
    val backIsPage: Boolean get() = !playerOpen.value && !panelOver.value && stack.size > 1

    val canGoBack: Boolean get() = playerOpen.value || panelOver.value || stack.size > 1 || tab.value != Tab.Home
}

enum class PlayerView { Cover, Lyrics, Queue }

/** Forward to a new page, back to the one before, or to another tab. */
enum class Move { Forward, Back, Tab }

enum class PanelView { NowPlaying, Queue }

val LocalGraph = staticCompositionLocalOf<AppGraph> { error("no graph") }
val LocalSession = staticCompositionLocalOf<MusicSession> { error("no session") }
val LocalPlayer = staticCompositionLocalOf<LocalPlayback> { error("no player") }
val LocalNav = staticCompositionLocalOf<Navigator> { error("no navigator") }

/** The window's width class, as the Windows app's breakpoints: phone below 600 dp; a library rail below 860; the right
 *  panel from 1100. */
enum class Layout { Phone, TabletNarrow, Tablet, TabletWide }

val LocalLayout = staticCompositionLocalOf { Layout.Phone }
