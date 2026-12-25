package com.creeperux.sonus.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.luminance
import com.creeperux.sonus.ui.components.lightened
import com.creeperux.sonus.ui.components.tints
import com.creeperux.sonus.ui.theme.DarkColors
import com.creeperux.sonus.ui.theme.LightColors
import com.creeperux.sonus.ui.theme.Tints
import com.google.common.truth.Truth.assertThat
import com.google.common.truth.Truth.assertWithMessage
import org.junit.Test

/** The colour a page takes from its cover (rule V2), and whether text reads on it. */
class TintTest {
    private val covers = listOf(Color.Black, Color(0xFF5A1010), Color(0xFF0000FF), Color(0xFF00FF00), Color(0xFFFF3C3C), Color(0xFF787878), Color.White, Tints.Neutral, Tints.Liked, Tints.Library)

    private fun contrast(a: Color, b: Color): Float {
        val (dark, light) = listOf(a.luminance(), b.luminance()).sorted()
        return (light + 0.05f) / (dark + 0.05f)
    }

    @Test
    fun textReadsOnEveryCoversColourInTheLightTheme() {
        val c = LightColors
        for (cover in covers) for (page in tints(cover, c).toList()) {
            for ((what, ink) in listOf("text" to c.text, "muted" to c.mutedOnWindow, "quiet" to c.quietOnWindow, "accent" to c.accentTextOnWindow, "a line sung" to c.text.copy(alpha = 0.68f))) {
                assertWithMessage("$what on the page of $cover").that(contrast(ink.compositeOver(page), page)).isAtLeast(4.5f)
            }
        }
    }

    @Test
    fun aDarkCoverIsMixedWithWhiteAndABrightOneIsAsItIs() {
        assertThat(Color(0xFFFFE0E0).lightened()).isEqualTo(Color(0xFFFFE0E0))
        val black = Color.Black.lightened()
        assertThat(black.red).isWithin(0.005f).of(120 / 255f) // the least brightness of all
        assertThat(black.green).isWithin(0.005f).of(black.red)
        // in the dark theme nothing is lightened
        val (top, _) = tints(Color.Black, DarkColors)
        assertThat(top.luminance()).isLessThan(DarkColors.panel.luminance())
    }
}
