package com.creeperux.sonus.playback

import com.creeperux.sonus.core.RedirectRefusedException
import com.creeperux.sonus.core.Redirects
import com.creeperux.sonus.core.SubsonicClient
import okhttp3.HttpUrl
import okhttp3.Interceptor
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import java.io.IOException

/** Only these clients follow media redirects manually. Keep the API client and its network guard intact. */
internal fun OkHttpClient.mediaClient(streamGuard: StreamIfRangeInterceptor? = null): OkHttpClient = newBuilder()
    .followRedirects(false)
    .apply {
        networkInterceptors().remove(Redirects.guard)
        if (streamGuard != null) addInterceptor(streamGuard)
    }
    .addInterceptor(MediaMirror)
    .build()

internal val coverHttp by lazy { SubsonicClient.Shared.mediaClient() }
internal fun HttpUrl.direct(): HttpUrl = newBuilder().setQueryParameter("sonusMirror", "0").build()

/** The previous bytes came from R2. Its validator is meaningful only there. */
internal class MirrorRange(val etag: String)

private const val SAYS = "X-Sonus-"

internal object MediaMirror : Interceptor {
    private val host = Regex("[0-9a-f]{32}\\.r2\\.cloudflarestorage\\.com")
    private val date = Regex("[0-9]{8}T[0-9]{6}Z")
    private val signature = Regex("[0-9a-f]{64}")
    private val credential = Regex("[A-Za-z0-9]+/[0-9]{8}/[A-Za-z0-9-]+/s3/aws4_request")

    // Only the path-style, host-signed URLs issued by server/src/mirror/s3.rs. R2 verifies the signature and expiry.
    private fun signed(url: HttpUrl): Boolean = url.isHttps && url.port == 443 && host.matches(url.host) &&
        url.username.isEmpty() && url.password.isEmpty() && url.fragment == null &&
        url.pathSegments.size >= 2 && url.pathSegments.none { it.isEmpty() } && url.querySize == 6 &&
        url.queryParameter("X-Amz-Algorithm") == "AWS4-HMAC-SHA256" && url.queryParameter("X-Amz-SignedHeaders") == "host" &&
        date.matches(url.queryParameter("X-Amz-Date").orEmpty()) && credential.matches(url.queryParameter("X-Amz-Credential").orEmpty()) &&
        (url.queryParameter("X-Amz-Expires")?.toIntOrNull() ?: 0) in 1..604800 && signature.matches(url.queryParameter("X-Amz-Signature").orEmpty())

    private fun eligible(request: Request): Boolean = (request.method == "GET" || request.method == "HEAD") &&
        request.url.queryParameterValues("sonusMirror") == listOf("1") &&
        request.url.encodedPath.removeSuffix(".view").let { it.endsWith("/rest/stream") || it.endsWith("/rest/getCoverArt") }

    override fun intercept(chain: Interceptor.Chain): Response {
        val original = chain.request()
        var req = original
        var allowMirror = eligible(original)
        repeat(20) {
            val res = chain.proceed(req)
            val to = Redirects.target(res) ?: return res
            res.close()
            if (Redirects.mayFollow(req.url, to)) {
                req = req.newBuilder().url(to).apply {
                    if (req.url.scheme != to.scheme || req.url.port != to.port) removeHeader("Authorization")
                }.build()
                allowMirror = allowMirror && eligible(req)
            } else {
                if (!allowMirror || res.code != 302 || !signed(to)) throw RedirectRefusedException(req.url, to)
                val range = original.tag(MirrorRange::class.java)
                try {
                    fetch(chain, original, to, range, res)?.let { return it }
                } catch (e: IOException) {
                    if (chain.call().isCanceled()) throw IOException("Canceled")
                }
                // Already decoding R2 bytes: restart at the timestamp before opening another representation.
                if (range != null) throw original.mirrorChanged()
                req = original.newBuilder().url(original.url.direct()).build()
                allowMirror = false
            }
        }
        throw IOException("too many media redirects")
    }

    /** [sent]: the server's redirect. It says what the object is (X-Sonus-Quality...); the bucket does not know. */
    private fun fetch(chain: Interceptor.Chain, original: Request, url: HttpUrl, range: MirrorRange?, sent: Response): Response? {
        // A new request, even for HEAD. Never copy auth, cookies, referrer or the original query onto the signed URL.
        val req = Request.Builder().url(url).method(original.method, null).header("Accept-Encoding", "identity").apply {
            original.header("Range")?.let { header("Range", it) }
            if (range != null) header("If-Range", range.etag)
        }.build()
        val res = chain.proceed(req)
        var accepted = false
        try {
            if (res.code != 200 && res.code != 206) return null // includes a second redirect, forbidden even on R2
            if (res.code == 206) {
                val start = req.header("Range")?.removePrefix("bytes=")?.substringBefore('-')?.toLongOrNull() ?: return null
                if (res.header("Content-Range")?.startsWith("bytes $start-") != true) return null
            }
            if (original.method == "GET") {
                val body = res.body.source()
                if (body.exhausted()) return null
                // Check the entire scaled cover before Coil can cache a truncated body. Bound the read in memory.
                if (original.url.encodedPath.removeSuffix(".view").endsWith("/getCoverArt")) {
                    val size = res.body.contentLength()
                    if (body.request(16L * 1024 * 1024 + 1) || (size >= 0 && body.buffer.size != size)) return null
                }
            }
            val logical = original.newBuilder().tag(MediaMirror::class.java, this).build()
            accepted = true
            val headers = res.headers.newBuilder().apply {
                res.headers.names().filter { it.startsWith(SAYS, ignoreCase = true) }.forEach { removeAll(it) }
                sent.headers.filter { it.first.startsWith(SAYS, ignoreCase = true) }.forEach { add(it.first, it.second) }
            }.build()
            return res.newBuilder().request(logical).headers(headers).networkResponse(null).priorResponse(null).build()
        } finally {
            if (!accepted) res.close()
        }
    }
}

internal fun Request.mirrorChanged() = StreamRepresentationChangedIOException(url.queryParameter("id"), url.toString(), direct = true)
