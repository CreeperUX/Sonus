package com.creeperux.sonus.playback

import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import com.creeperux.sonus.core.StreamHeaderInfo
import okhttp3.Interceptor
import okhttp3.Response
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap

/**
 * Thrown by [StreamIfRangeInterceptor] when a Range request guarded with `If-Range` returns `200 OK` with a different
 * (or missing) ETag because the server's representation changed mid-stream (e.g. a pending rendition became ready).
 */
internal class StreamRepresentationChangedIOException(
    val songId: String?,
    val urlKey: String,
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
 * OkHttp network interceptor that captures `X-Sonus-*` headers and guards `Range` requests on `sonusRenditions`
 * servers with `If-Range: <strong-etag>`.
 *
 * When the server responds `200 OK` with a different ETag (representation changed mid-stream), this interceptor
 * preserves the OLD ETag in [streamEtags] (never overwriting it before throwing) and throws
 * [StreamRepresentationChangedIOException] so [StreamLoadErrorHandlingPolicy] disables retries and lets
 * `onPlayerError` perform a clean reload from the current timestamp after clearing the stale ETag.
 */
internal class StreamIfRangeInterceptor(
    private val streamEtags: ConcurrentHashMap<String, String>,
    private val shouldGuard: () -> Boolean,
    private val onStreamHeaders: (songId: String, info: StreamHeaderInfo) -> Unit = { _, _ -> },
) : Interceptor {
    override fun intercept(chain: Interceptor.Chain): Response {
        val origReq = chain.request()
        val reqUrl = origReq.url
        val isStream = reqUrl.encodedPath.endsWith("/stream.view") || reqUrl.encodedPath.endsWith("/stream")
        val guard = isStream && shouldGuard()
        var req = origReq
        var sentIfRange: String? = null
        if (guard && req.header("Range") != null && req.header("If-Range") == null) {
            val cached = streamEtags[reqUrl.toString()]
            if (!cached.isNullOrEmpty() && cached.startsWith("\"")) {
                sentIfRange = cached
                req = req.newBuilder().header("If-Range", cached).build()
            }
        }
        val res = chain.proceed(req)
        val url = res.request.url
        if (isStream) {
            val songId = url.queryParameter("id")
            val etag = res.header("ETag")?.trim()
            val urlKey = url.toString()

            // Check representation change BEFORE updating streamEtags so the old ETag stays intact if anything retries.
            if (sentIfRange != null && res.code == 200 && (etag == null || etag != sentIfRange)) {
                res.close()
                throw StreamRepresentationChangedIOException(songId, urlKey)
            }

            if (guard && !etag.isNullOrEmpty() && etag.startsWith("\"")) {
                if (streamEtags.size > 256) streamEtags.clear()
                streamEtags[urlKey] = etag
            }
            val q = res.header("X-Sonus-Quality")
            val fmt = res.header("X-Sonus-Format")
            if (!songId.isNullOrEmpty() && (!q.isNullOrEmpty() || !fmt.isNullOrEmpty())) {
                onStreamHeaders(
                    songId,
                    StreamHeaderInfo(
                        quality = q,
                        format = fmt,
                        sampleRate = res.header("X-Sonus-Sample-Rate")?.toIntOrNull(),
                        bitDepth = res.header("X-Sonus-Bit-Depth")?.toIntOrNull(),
                        bitRate = res.header("X-Sonus-Bit-Rate")?.toIntOrNull(),
                    ),
                )
            }
        }
        return res
    }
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
