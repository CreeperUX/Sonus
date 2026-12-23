package com.creeperux.sonus.ui.components

import android.graphics.Bitmap
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import coil3.SingletonImageLoader
import coil3.request.ImageRequest
import coil3.request.SuccessResult
import coil3.request.allowHardware
import coil3.toBitmap
import com.creeperux.sonus.ui.Motion
import com.creeperux.sonus.ui.theme.Sonus
import com.creeperux.sonus.ui.theme.SonusValues
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * The colour of a cover as every client takes it (rule V2; the numbers: SonusValues.Tint): the average of the cover scaled
 * down to a few pixels, darkened when it is bright. [url] is the cover at 64 px. Null until it is known.
 */
@Composable
fun rememberCoverColor(url: String?): Color? {
    val context = LocalContext.current
    val color by produceState<Color?>(null, url) {
        value = null
        if (url == null) return@produceState
        val result = SingletonImageLoader.get(context).execute(ImageRequest.Builder(context).data(url).size(SonusValues.Tint.SAMPLE).allowHardware(false).build())
        val bitmap = (result as? SuccessResult)?.image?.toBitmap() ?: return@produceState
        value = withContext(Dispatchers.Default) { average(bitmap) }
    }
    return color
}

private fun average(b: Bitmap): Color {
    val n = SonusValues.Tint.SAMPLE
    val small = if (b.width == n && b.height == n) b else Bitmap.createScaledBitmap(b, n, n, true)
    var r = 0L
    var g = 0L
    var bl = 0L
    val px = IntArray(n * n)
    small.getPixels(px, 0, n, 0, 0, n, n)
    for (p in px) {
        r += (p shr 16) and 0xff
        g += (p shr 8) and 0xff
        bl += p and 0xff
    }
    var rr = r / px.size.toDouble()
    var gg = g / px.size.toDouble()
    var bb = bl / px.size.toDouble()
    val luma = SonusValues.Tint.LUMINANCE_RED * rr + SonusValues.Tint.LUMINANCE_GREEN * gg + SonusValues.Tint.LUMINANCE_BLUE * bb
    if (luma > SonusValues.Tint.MAX_LUMINANCE) {
        val k = SonusValues.Tint.MAX_LUMINANCE / luma
        rr *= k; gg *= k; bb *= k
    }
    return Color(rr.toFloat() / 255f, gg.toFloat() / 255f, bb.toFloat() / 255f)
}

/** A colour made darker by [amount] (0–1). */
fun Color.shade(amount: Float): Color = lerp(this, Color.Black, amount)

/**
 * The page tint behind a page's header (rule V2): the colour mixed into the panel at the top, a darker shade of it further
 * down, the panel's own colour at the end, less of it all in the light. It fades in, is drawn from the top of its box
 * downwards over [height], and scrolls with the page.
 */
@Composable
fun Modifier.pageTint(color: Color?, height: Dp = SonusValues.Tint.height): Modifier {
    val c = Sonus.colors
    val alpha = remember { Animatable(0f) }
    LaunchedEffect(color) {
        if (color != null) alpha.animateTo(1f, tween(Motion.TINT))
    }
    val panel = c.panel
    val topMix = if (c.isDark) SonusValues.Tint.TOP_MIX_DARK else SonusValues.Tint.TOP_MIX_LIGHT
    val middleMix = if (c.isDark) SonusValues.Tint.MIDDLE_MIX_DARK else SonusValues.Tint.MIDDLE_MIX_LIGHT
    return this.drawBehind {
        val tint = color ?: return@drawBehind
        val h = height.toPx()
        val top = lerp(panel, tint, topMix)
        val middle = lerp(panel, tint.shade(SonusValues.Tint.MIDDLE_SHADE), middleMix)
        drawRect(
            Brush.verticalGradient(0f to top, SonusValues.Tint.MIDDLE to middle, 1f to panel, startY = 0f, endY = h),
            size = androidx.compose.ui.geometry.Size(size.width, h),
            alpha = alpha.value,
        )
    }
}

/** A full-width box carrying the tint, for pages that put it behind their own content. */
@Composable
fun TintBox(color: Color?, height: Dp = SonusValues.Tint.height) {
    Box(Modifier.fillMaxWidth().height(1.dp).pageTint(color, height))
}
