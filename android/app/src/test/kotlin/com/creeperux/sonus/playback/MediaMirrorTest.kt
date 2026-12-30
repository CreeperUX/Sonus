package com.creeperux.sonus.playback

import com.creeperux.sonus.core.Login
import com.creeperux.sonus.core.RedirectRefusedException
import com.creeperux.sonus.core.Redirects
import com.creeperux.sonus.core.StreamHeaderInfo
import com.creeperux.sonus.core.SubsonicClient
import com.google.common.truth.Truth.assertThat
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.asResponseBody
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import okio.ForwardingSource
import okio.buffer
import org.junit.Assert.assertThrows
import org.junit.Test
import java.io.IOException

/** Intercept immediately before OkHttp's transport. Even the signed host never reaches DNS. */
class MediaMirrorTest {
    private val api = SubsonicClient(Login.withApiKey("https://home/music", "demo", "secret"), "Sonus")
    private val stream = Request.Builder().url(api.streamUrl("s1", sonusQuality = "lossless")).build()
    private val cover = Request.Builder().url(api.coverUrl("a", 512)).build()
    private val host = "0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com"
    private val signed = "https://$host/bucket/m/s1/123?X-Amz-Algorithm=AWS4-HMAC-SHA256&" +
        "X-Amz-Credential=key%2F20261217%2Fauto%2Fs3%2Faws4_request&X-Amz-Date=20261217T120000Z&" +
        "X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Signature=${"a".repeat(64)}"
    private val calls = mutableListOf<Request>()
    private val store = newStreamEtagStore()
    private fun client(reply: (Request) -> Response): OkHttpClient = SubsonicClient.Shared
        .mediaClient(StreamIfRangeInterceptor(store, { true })).newBuilder()
        .addInterceptor { chain -> reply(chain.request().also { calls += it }) }.build()

    private fun Request.answer(code: Int, body: String = "", tag: String = "\"r2\""): Response = Response.Builder()
        .request(this).protocol(Protocol.HTTP_1_1).code(code).message("test").header("ETag", tag).body(body.toResponseBody()).build()
    private fun Request.redirect(target: String = signed) = answer(302).newBuilder().header("Location", target).build()
    private fun OkHttpClient.read(req: Request) = newCall(req).execute().use { it.body.string() }

    @Test fun onlyMediaOptsInAndEachMethodGetsItsOwnSignature() {
        assertThat(stream.url.queryParameter("sonusMirror")).isEqualTo("1")
        assertThat(cover.url.queryParameter("sonusMirror")).isEqualTo("1")
        assertThat(api.url("ping")).doesNotContain("sonusMirror")
        val client = client { req ->
            val target = if (req.method == "HEAD") signed.replace("a".repeat(64), "b".repeat(64)) else signed
            if (req.url.host == "home") req.redirect(target) else {
                assertThat(req.url.toString()).isEqualTo(target)
                assertThat(req.headers.names()).containsExactly("Accept-Encoding")
                req.answer(200, if (req.method == "HEAD") "" else "image")
            }
        }
        val auth = cover.newBuilder().header("Authorization", "Bearer secret").header("Cookie", "secret")
            .header("Referer", cover.url.toString()).header("X-Api-Key", "secret").build()
        client.read(auth.newBuilder().head().build())
        client.newCall(auth).execute().use {
            assertThat(it.request.url).isEqualTo(cover.url)
            assertThat(it.body.string()).isEqualTo("image")
        }
        assertThat(calls.map { it.method }).containsExactly("HEAD", "HEAD", "GET", "GET").inOrder()
    }

    @Test fun refusedRedirectsNeverReachAnotherHost() {
        val bad = listOf(
            signed.replace("https:", "http:"), signed.replace(host, "$host.evil"), signed.replace(host, "user@$host"),
            signed.replace(host, "$host:8443"), signed.replace(host, "other.r2.cloudflarestorage.com"),
            signed.substringBefore('?'), "$signed&apiKey=secret", "$signed#secret", signed.replace("X-Amz-Signature", "signature"),
        )
        for (target in bad) {
            val client = client { it.redirect(target) }
            assertThrows(RedirectRefusedException::class.java) { client.read(stream) }
        }
        val client = client { it.redirect() }
        for (req in listOf(stream.newBuilder().url(stream.url.direct()).build(),
            Request.Builder().url(api.url("ping", "sonusMirror" to 1)).build(), stream.newBuilder().delete().build())) {
            assertThrows(RedirectRefusedException::class.java) { client.read(req) }
        }
        assertThat(calls).hasSize(bad.size + 3)
        assertThat(calls.all { it.url.host == "home" }).isTrue()
        assertThrows(RedirectRefusedException::class.java) { Redirects.check(stream.redirect()) }
    }

    @Test fun expiredOrUnreachableMirrorRetriesOnlyTheOriginalAuthenticatedAddressOnce() {
        for (failure in listOf(403, 404, 503, 302, 0)) {
            calls.clear()
            val client = client { req ->
                when (calls.size) {
                    1 -> req.redirect()
                    2 -> when (failure) {
                        0 -> throw IOException("timeout")
                        302 -> req.redirect("https://$host/again")
                        else -> req.answer(failure)
                    }
                    else -> req.answer(502, "origin failure")
                }
            }
            assertThat(client.read(cover)).isEqualTo("origin failure")
            assertThat(calls.map { it.url.toString() }).containsExactly(cover.url.toString(), signed,
                cover.url.toString().replace("sonusMirror=1", "sonusMirror=0")).inOrder()
        }
    }

    @Test fun sameHostRedirectStillWorksButFallbackCannotReenterR2() {
        val client = client { req ->
            when (calls.size) {
                1 -> req.redirect(cover.url.toString().replace("/music/", "/new/"))
                2 -> req.redirect()
                3 -> req.answer(403)
                else -> req.redirect()
            }
        }
        assertThrows(RedirectRefusedException::class.java) { client.read(cover) }
        assertThat(calls).hasSize(4)
        assertThat(calls.last().url).isEqualTo(cover.url.direct())
        assertThat(calls.count { it.url.host == host }).isEqualTo(1)
    }

    @Test fun originalRangeSurvivesFallbackAndSubsequentReadsUseTheOriginValidator() {
        val seek = stream.newBuilder().header("Range", "bytes=12-").build()
        val client = client { req ->
            when (calls.size) {
                1 -> req.redirect()
                2 -> req.answer(403)
                else -> req.answer(206, "origin", "\"original\"")
            }
        }
        assertThat(client.read(seek)).isEqualTo("origin")
        assertThat(client.read(seek)).isEqualTo("origin")
        assertThat(calls.all { it.header("Range") == "bytes=12-" }).isTrue()
        assertThat(calls.map { it.url.toString() }).containsExactly(stream.url.toString(), signed,
            stream.url.direct().toString(), stream.url.direct().toString()).inOrder()
        assertThat(calls.last().header("If-Range")).isEqualTo("\"original\"")
    }

    @Test fun mirrorRangeGetsFreshSignatureAndCannotSpliceAnotherRepresentation() {
        val seek = stream.newBuilder().header("Range", "bytes=12-").build()
        for (failure in listOf(403, 206, 200)) {
            calls.clear()
            val client = client { req ->
                if (req.url.host == "home") req.redirect() else when (calls.size) {
                    2 -> req.answer(200, "first")
                    4 -> req.answer(206, "second").newBuilder().header("Content-Range", "bytes 12-17/100").build()
                    else -> req.answer(failure, "third", "\"new\"").newBuilder().header("Content-Range", "bytes 12-16/100").build()
                }
            }
            assertThat(client.read(stream)).isEqualTo("first")
            assertThat(client.read(seek)).isEqualTo("second")
            assertThat(calls[2].header("If-Range")).isNull()
            assertThat(calls[3].header("If-Range")).isEqualTo("\"r2\"")
            assertThat(calls[3].header("Range")).isEqualTo("bytes=12-")
            val error = assertThrows(StreamRepresentationChangedIOException::class.java) { client.read(seek) }
            assertThat(error.direct).isTrue()
            assertThat(error.urlKey).isEqualTo(stream.url.toString())
            assertThat(error.songId).isEqualTo("s1")
            assertThat(calls).hasSize(6) // the timestamp reload, not this byte request, will make the direct call
        }
    }

    @Test fun truncatedCoverFallsBackBeforeCachingAndBrokenStreamSignalsTimestampReload() {
        val client = client { req ->
            if (req.url.host == "home") {
                if (req.url.queryParameter("sonusMirror") == "1") req.redirect() else req.answer(200, "image")
            } else {
                val broken = object : ForwardingSource(Buffer().writeUtf8("partial")) {
                    override fun read(sink: Buffer, byteCount: Long): Long = super.read(sink, byteCount).also {
                        if (it == -1L) throw IOException("connection lost")
                    }
                }
                req.answer(200).newBuilder().body(broken.buffer().asResponseBody()).build()
            }
        }
        assertThat(client.read(cover)).isEqualTo("image")
        // twice the player may open it again where it stopped; then the song restarts from the origin
        repeat(2) {
            val lost = assertThrows(IOException::class.java) { client.read(stream) }
            assertThat(isRepresentationChangedError(lost)).isFalse()
        }
        val error = assertThrows(StreamRepresentationChangedIOException::class.java) { client.read(stream) }
        assertThat(error.direct).isTrue()
        assertThat(error.urlKey).isEqualTo(stream.url.toString())
    }

    @Test fun aLostMirrorConnectionGoesOnOnTheMirrorAsLongAsBytesComeThrough() {
        val big = 1024 * 1024 + 1
        val client = client { req ->
            if (req.url.host == "home") req.redirect() else {
                val broken = object : ForwardingSource(Buffer().write(ByteArray(big))) {
                    override fun read(sink: Buffer, byteCount: Long): Long = super.read(sink, byteCount).also {
                        if (it == -1L) throw IOException(signed)
                    }
                }
                val from = req.header("Range")?.removePrefix("bytes=")?.removeSuffix("-")
                req.answer(if (from == null) 200 else 206).newBuilder().body(broken.buffer().asResponseBody()).apply {
                    if (from != null) header("Content-Range", "bytes $from-99999999/100000000")
                }.build()
            }
        }
        repeat(6) { n ->
            val req = if (n == 0) stream else stream.newBuilder().header("Range", "bytes=${n * big}-").build()
            val lost = assertThrows(IOException::class.java) { client.read(req) }
            assertThat(isRepresentationChangedError(lost)).isFalse()
            assertThat(lost.toString()).doesNotContain("X-Amz-")
        }
        val later = calls.filter { it.url.host == host }.drop(1)
        assertThat(later).hasSize(5)
        assertThat(later.all { it.header("If-Range") == "\"r2\"" }).isTrue()
    }

    @Test fun theServerSaysWhatTheMirrorPlays() {
        val heard = mutableListOf<StreamHeaderInfo>()
        var says = mapOf("X-Sonus-Quality" to "lossless", "X-Sonus-Format" to "flac", "X-Sonus-Sample-Rate" to "96000", "X-Sonus-Bit-Depth" to "24", "X-Sonus-Bit-Rate" to "2900")
        val client = SubsonicClient.Shared
            .mediaClient(StreamIfRangeInterceptor(store, { true }) { _, info -> heard += info }).newBuilder()
            .addInterceptor { chain ->
                val req = chain.request()
                if (req.url.host == "home") req.redirect().newBuilder().apply { says.forEach { (k, v) -> header(k, v) } }.build()
                // what the bucket itself says does not count
                else req.answer(200, "song").newBuilder().header("X-Sonus-Quality", "bucket").build()
            }.build()
        assertThat(client.read(stream)).isEqualTo("song")
        says = emptyMap() // an older server
        assertThat(client.read(stream)).isEqualTo("song")
        assertThat(heard).containsExactly(StreamHeaderInfo("lossless", "flac", 96000, 24, 2900), StreamHeaderInfo(quality = "original")).inOrder()
    }
}
