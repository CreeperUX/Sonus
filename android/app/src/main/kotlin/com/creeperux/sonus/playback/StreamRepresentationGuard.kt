package com.creeperux.sonus.playback

import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import com.creeperux.sonus.core.StreamHeaderInfo
import okhttp3.Interceptor
import okhttp3.Response
import okhttp3.ResponseBody.Companion.asResponseBody
import okio.Buffer
import okio.ForwardingSource
import okio.buffer
import java.io.IOException

/** The old byte offset is no longer safe. A failed R2 transfer also pins the reload to the origin. */
internal class StreamRepresentationChangedIOException(
    val songId: String?,
    val urlKey: String,
    val direct: Boolean = false,
) : IOException("stream representation changed")

internal fun findRepresentationChangedError(error: Throwable?): StreamRepresentationChangedIOException? {
    var cur = error
    while (cur != null) {
        if (cur is StreamRepresentationChangedIOException) return cur
        cur = cur.cause
    }
    return null
}

internal fun isRepresentationChangedError(error: Throwable?): Boolean = findRepresentationChangedError(error) != null

/**
 * The ETags [StreamIfRangeInterceptor] guards Range requests with, per stream URL: at most [max], the least recently
 * used dropped first. Every guarded request reads its URL's entry, so the playing song and the preloaded next one stay
 * in it; clearing it whole (as when it filled up) would drop their guard and let a Range request splice a new
 * representation onto the old one (review 4 §1.1).
 */
internal fun newStreamEtagStore(max: Int = 256): MutableMap<String, String> = lastUsed(max)

private fun <V> lastUsed(max: Int): MutableMap<String, V> =
    java.util.Collections.synchronizedMap(object : LinkedHashMap<String, V>(64, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, V>?): Boolean = size > max
    })

/** Guard the logical stream across all hops. R2 and the origin have independent validators, even for the same song. */
private const val MIRROR = "r2:"

/**
 * How often a song's connection to R2 may be lost before the origin takes over, counted anew once [ENOUGH] bytes came
 * through. R2 closes a connection that stands still (paused, the buffer full): ExoPlayer opens it again where it
 * stopped, with a fresh link and R2's own validator, and the song stays there.
 */
private const val LOST_CONNECTIONS = 2
private const val ENOUGH = 1024L * 1024

internal class StreamIfRangeInterceptor(
    private val streamEtags: MutableMap<String, String>,
    private val shouldGuard: () -> Boolean,
    private val onStreamHeaders: (songId: String, info: StreamHeaderInfo) -> Unit = { _, _ -> },
) : Interceptor {
    private val lost = lastUsed<Int>(64)

    override fun intercept(chain: Interceptor.Chain): Response {
        val original = chain.request()
        val url = original.url
        if (original.method != "GET" || !url.encodedPath.removeSuffix(".view").endsWith("/stream")) return chain.proceed(original)
        val key = url.toString()
        val songId = url.queryParameter("id")
        val guard = shouldGuard()
        val optedIn = url.queryParameter("sonusMirror") == "1"
        val previous = if (original.header("Range") != null) streamEtags[key] else null
        val fromMirror = previous?.startsWith(MIRROR) == true
        val validator = previous?.removePrefix(MIRROR)?.takeIf { it.startsWith('"') && (fromMirror || guard) }
        val req = original.newBuilder().apply {
            if (fromMirror) {
                if (validator == null) throw original.mirrorChanged()
                removeHeader("If-Range")
                tag(MirrorRange::class.java, MirrorRange(validator))
            } else {
                // Stay on the origin once decoding its bytes, including after an in-place fallback.
                if (optedIn && (previous != null || original.header("If-Range") != null)) url(original.url.direct())
                if (validator != null && original.header("If-Range") == null) header("If-Range", validator)
            }
        }.build()
        val res = chain.proceed(req)
        if (fromMirror && res.code == 416) {
            res.close()
            throw original.mirrorChanged()
        }
        if (res.code != 200 && res.code != 206) return res
        val mirror = res.request.tag(MediaMirror::class.java) != null
        val etag = res.header("ETag")?.trim()?.takeIf { it.startsWith('"') && it.endsWith('"') }
        // A different (or absent) validator is unsafe even on 206: some stores ignore If-Range.
        if (fromMirror && (!mirror || etag != validator)) {
            res.close()
            throw original.mirrorChanged()
        }
        if (!fromMirror && validator != null && etag != validator && (res.code == 200 || etag != null)) {
            res.close()
            throw StreamRepresentationChangedIOException(songId, key)
        }
        if (mirror) {
            streamEtags[key] = MIRROR + etag.orEmpty()
            // (a server that does not say what it sends us to only sends us to originals)
            if (songId != null) onStreamHeaders(songId, res.says().let { if (it.quality.isNullOrEmpty()) it.copy(quality = "original") else it })
            // Mid-body I/O errors happen after the interceptor returned. Never append origin bytes to this response: the
            // player's next request either goes on with this very object (above), or restarts at the timestamp.
            val body = res.body
            val source = object : ForwardingSource(body.source()) {
                private var came = 0L

                override fun read(sink: Buffer, byteCount: Long): Long = try {
                    super.read(sink, byteCount).also {
                        if (it > 0 && came < ENOUGH) {
                            came += it
                            if (came >= ENOUGH) lost.remove(key)
                        }
                    }
                } catch (e: IOException) {
                    if (chain.call().isCanceled()) throw e
                    if (etag != null && lost.merge(key, 1, Int::plus)!! <= LOST_CONNECTIONS) throw IOException("mirror connection lost")
                    lost.remove(key)
                    throw original.mirrorChanged()
                }
            }
            return res.newBuilder().body(source.buffer().asResponseBody(body.contentType(), body.contentLength())).build()
        }
        // An origin 206 honoring If-Range can omit the validator. Keep using the one it matched.
        val originTag = etag ?: validator
        if (optedIn || (guard && originTag != null)) streamEtags[key] = if (guard) originTag.orEmpty() else ""
        val says = res.says()
        if (!songId.isNullOrEmpty() && (!says.quality.isNullOrEmpty() || !says.format.isNullOrEmpty())) onStreamHeaders(songId, says)
        return res
    }

    private fun Response.says() = StreamHeaderInfo(
        quality = header("X-Sonus-Quality"),
        format = header("X-Sonus-Format"),
        sampleRate = header("X-Sonus-Sample-Rate")?.toIntOrNull(),
        bitDepth = header("X-Sonus-Bit-Depth")?.toIntOrNull(),
        bitRate = header("X-Sonus-Bit-Rate")?.toIntOrNull(),
    )
}

/**
 * Custom ExoPlayer load error policy that refuses to retry [StreamRepresentationChangedIOException] at the old byte
 * offset, handing control immediately to `Player.Listener.onPlayerError` for a clean timestamp reload.
 */
@OptIn(UnstableApi::class)
internal class StreamLoadErrorHandlingPolicy : DefaultLoadErrorHandlingPolicy() {
    override fun getRetryDelayMsFor(loadErrorInfo: LoadErrorHandlingPolicy.LoadErrorInfo): Long {
        if (isRepresentationChangedError(loadErrorInfo.exception)) {
            return C.TIME_UNSET
        }
        return super.getRetryDelayMsFor(loadErrorInfo)
    }
}
