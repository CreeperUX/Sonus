package com.creeperux.sonus.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.creeperux.sonus.R
import com.creeperux.sonus.data.ThemeMode

/**
 * The colours as the app's code calls them: the values every Sonus client shares (SonusValues, generated from
 * docs/experience/values.json), dark and light. Change them there.
 */
@Immutable
data class SonusColors(
    val isDark: Boolean,
    val window: Color,
    val panel: Color,
    val raised: Color,
    val raisedHover: Color,
    val tile: Color,
    val divider: Color,
    val text: Color,
    val textMuted: Color,
    val textQuiet: Color,
    /** Text on the window's colour (the tablet's bars, the phone's tabs) and on a page that takes its cover's: see [OnWindow]. */
    val mutedOnWindow: Color,
    val quietOnWindow: Color,
    val accentTextOnWindow: Color,
    val accent: Color,
    val onAccent: Color,
    /** The accent as text (the light mode's fill colour is too pale for it). */
    val accentText: Color,
    /** The accent as a small mark: the position being dragged, the song that plays. */
    val accentMark: Color,
    val bad: Color,
    val good: Color,
    val warn: Color,
    val info: Color,
    val toast: Color,
    /** The play button of the player bar: white in the dark, ink in the light. */
    val playButton: Color,
    val onPlayButton: Color,
    /** The played part of the position, and while it is dragged. */
    val progress: Color,
    val progressActive: Color,
    /** The big play button of a page, and a card's. */
    val pagePlay: Color,
)

private fun colors(dark: Boolean, v: SonusPalette) = SonusColors(
    isDark = dark, window = v.window, panel = v.panel, raised = v.raised, raisedHover = v.raisedHi, tile = v.tile, divider = v.line,
    text = v.text, textMuted = v.muted, textQuiet = v.quiet, mutedOnWindow = v.mutedOnWindow, quietOnWindow = v.quietOnWindow, accentTextOnWindow = v.accentTextOnWindow,
    accent = v.accent, onAccent = v.onAccent, accentText = v.accentText, accentMark = v.accentMark,
    bad = v.bad, good = v.good, warn = v.warn, info = v.info, toast = v.toast, playButton = v.play, onPlayButton = v.onPlay,
    progress = v.progress, progressActive = v.progressActive, pagePlay = v.pagePlay,
)

val DarkColors = colors(dark = true, SonusValues.Dark)
val LightColors = colors(dark = false, SonusValues.Light)

/** On the phone's full-screen player, which is dark in either theme (rule V2). */
internal val OnTint = SonusValues.Dark

/** The fixed tints of pages without a cover (ViewParts.cs). */
object Tints {
    val Neutral = SonusValues.Tint.neutral
    val Liked = Color(0xFF8A6200)
    val Library = Color(0xFF3C4F59)
}

/** Chakra Petch SemiBold for titles (Latin only; Chinese falls back to the system font, drawn bold to match). */
val Display = FontFamily(Font(R.font.chakra_petch_semibold, FontWeight.Bold))

@Immutable
data class SonusType(
    val hero: TextStyle,
    val pageTitle: TextStyle,
    val section: TextStyle,
    val panelHeading: TextStyle,
    val cardTitle: TextStyle,
    val body: TextStyle,
    val bodySmall: TextStyle,
    val muted: TextStyle,
    val caption: TextStyle,
    val numbers: TextStyle,
    val nowPlaying: TextStyle,
    val lyric: TextStyle,
)

private val tabular = "tnum"

val Type = SonusType(
    hero = TextStyle(fontFamily = Display, fontWeight = FontWeight.Bold, fontSize = SonusValues.FontSize.hero, lineHeight = 46.sp),
    pageTitle = TextStyle(fontFamily = Display, fontWeight = FontWeight.Bold, fontSize = SonusValues.FontSize.pageTitle, lineHeight = 34.sp),
    section = TextStyle(fontFamily = Display, fontWeight = FontWeight.Bold, fontSize = SonusValues.FontSize.section, lineHeight = 26.sp),
    panelHeading = TextStyle(fontWeight = FontWeight.Bold, fontSize = SonusValues.FontSize.songTitle, lineHeight = 20.sp),
    cardTitle = TextStyle(fontWeight = FontWeight.Bold, fontSize = 14.sp, lineHeight = 19.sp),
    body = TextStyle(fontSize = SonusValues.FontSize.songTitle, lineHeight = 20.sp),
    bodySmall = TextStyle(fontSize = SonusValues.FontSize.secondary, lineHeight = 18.sp),
    muted = TextStyle(fontSize = SonusValues.FontSize.secondary, lineHeight = 18.sp),
    caption = TextStyle(fontSize = SonusValues.FontSize.secondary, lineHeight = 17.sp),
    numbers = TextStyle(fontSize = SonusValues.FontSize.figures, lineHeight = 16.sp, fontFeatureSettings = tabular),
    nowPlaying = TextStyle(fontFamily = Display, fontWeight = FontWeight.Bold, fontSize = 22.sp, lineHeight = 28.sp),
    lyric = TextStyle(fontWeight = FontWeight.Bold, fontSize = SonusValues.FontSize.lyrics, lineHeight = 34.sp),
)

/** Corner radii. */
object Shapes {
    val panel = SonusValues.Corner.panel
    val row = SonusValues.Corner.row
    val smallCover = SonusValues.Corner.smallCover
    val chip = 16.dp // a pill, at a chip's height
}

val LocalColors = staticCompositionLocalOf { DarkColors }

object Sonus {
    val colors: SonusColors @Composable get() = LocalColors.current
    val type: SonusType get() = Type
}

/** What lies on the window's colour, or on a page that takes its cover's: both are darker than a panel in the light theme, and
 *  secondary text and the accent as text have colours of their own there. */
@Composable
fun OnWindow(content: @Composable () -> Unit) {
    val c = Sonus.colors
    val there = remember(c) { c.copy(textMuted = c.mutedOnWindow, textQuiet = c.quietOnWindow, accentText = c.accentTextOnWindow) }
    CompositionLocalProvider(LocalColors provides there, content = content)
}

@Composable
fun SonusTheme(mode: ThemeMode = ThemeMode.System, content: @Composable () -> Unit) {
    val dark = when (mode) {
        ThemeMode.Dark -> true
        ThemeMode.Light -> false
        ThemeMode.System -> isSystemInDarkTheme()
    }
    val c = if (dark) DarkColors else LightColors
    val scheme = if (dark) {
        darkColorScheme(
            primary = c.accent, onPrimary = c.onAccent, secondary = c.accent, onSecondary = c.onAccent,
            background = c.window, onBackground = c.text, surface = c.panel, onSurface = c.text,
            surfaceVariant = c.raised, onSurfaceVariant = c.textMuted, surfaceContainer = c.raised, surfaceContainerHigh = c.raised,
            surfaceContainerHighest = c.raisedHover, surfaceContainerLow = c.panel, outline = c.divider, outlineVariant = c.divider,
            error = c.bad, inverseSurface = c.toast, inverseOnSurface = c.text, inversePrimary = c.accent,
        )
    } else {
        lightColorScheme(
            primary = c.accent, onPrimary = c.onAccent, secondary = c.accentText, onSecondary = c.panel,
            background = c.window, onBackground = c.text, surface = c.panel, onSurface = c.text,
            surfaceVariant = c.raised, onSurfaceVariant = c.textMuted, surfaceContainer = c.raised, surfaceContainerHigh = c.raised,
            surfaceContainerHighest = c.raisedHover, surfaceContainerLow = c.panel, outline = c.divider, outlineVariant = c.divider,
            error = c.bad, inverseSurface = c.toast, inverseOnSurface = c.text, inversePrimary = c.accentText,
        )
    }
    CompositionLocalProvider(LocalColors provides c) {
        MaterialTheme(colorScheme = scheme, content = content)
    }
}
