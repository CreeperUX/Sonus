package com.creeperux.sonus.playback

import com.creeperux.sonus.core.StreamHeaderInfo
import com.google.common.truth.Truth.assertThat
import okhttp3.OkHttpClient
import okhttp3.Request
import org.junit.Test
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

class StreamRepresentationGuardTest {
    @Test
    fun interceptorPreservesOldEtagOnRepresentationChangeAndGatesLegacyServers() {
        val etags = ConcurrentHashMap<String, String>()
        val seenHeaders = ConcurrentHashMap<String, StreamHeaderInfo>()
        val seenIfRanges = CopyOnWriteArrayList<String?>()
        val reqCount = AtomicInteger(0)

        ServerSocket(0, 8, InetAddress.getByName("127.0.0.1")).use { server ->
            val thread = Thread {
                while (!server.isClosed) {
                    val sock = try { server.accept() } catch (_: IOException) { break }
                    sock.use { s ->
                        val reader = s.getInputStream().bufferedReader()
                        var ifRange: String? = null
                        while (true) {
                            val line = reader.readLine() ?: break
                            if (line.isEmpty()) break
                            if (line.startsWith("If-Range:", ignoreCase = true)) {
                                ifRange = line.substringAfter(':').trim()
                            }
                        }
                        seenIfRanges += ifRange
                        val n = reqCount.incrementAndGet()
                        val out = s.getOutputStream()
                        if (n == 1) {
                            val body = "V1-ORIGINAL-BYTES"
                            out.write(
                                (
                                    "HTTP/1.1 200 OK\r\n" +
                                        "Content-Type: audio/wav\r\n" +
                                        "Accept-Ranges: bytes\r\n" +
                                        "ETag: \"v1-orig\"\r\n" +
                                        "X-Sonus-Quality: original\r\n" +
                                        "X-Sonus-Format: wav\r\n" +
                                        "Content-Length: ${body.length}\r\n" +
                                        "Connection: close\r\n\r\n" +
                                        body
                                    ).toByteArray(),
                            )
                        } else {
                            // Server switched to newly generated rendition: If-Range mismatched -> 200 OK with v2 ETag
                            val body = "V2-FLAC-RENDITION-BYTES"
                            out.write(
                                (
                                    "HTTP/1.1 200 OK\r\n" +
                                        "Content-Type: audio/flac\r\n" +
                                        "Accept-Ranges: bytes\r\n" +
                                        "ETag: \"v2-lossless\"\r\n" +
                                        "X-Sonus-Quality: lossless\r\n" +
                                        "X-Sonus-Format: flac\r\n" +
                                        "Content-Length: ${body.length}\r\n" +
                                        "Connection: close\r\n\r\n" +
                                        body
                                    ).toByteArray(),
                            )
                        }
                        out.flush()
                    }
                }
            }.apply { isDaemon = true; start() }

            val guardEnabled = AtomicReference(true)
            val client = OkHttpClient.Builder()
                .addNetworkInterceptor(
                    StreamIfRangeInterceptor(
                        streamEtags = etags,
                        shouldGuard = { guardEnabled.get() },
                        onStreamHeaders = { id, info -> seenHeaders[id] = info },
                    ),
                )
                .build()

            val url = "http://127.0.0.1:${server.localPort}/rest/stream.view?id=s1&sonusQuality=lossless"

            // 1. Initial GET captures strong ETag "v1-orig" and X-Sonus-* headers
            client.newCall(Request.Builder().url(url).build()).execute().use { res ->
                assertThat(res.code).isEqualTo(200)
                assertThat(res.body.string()).isEqualTo("V1-ORIGINAL-BYTES")
            }
            assertThat(etags[url]).isEqualTo("\"v1-orig\"")
            assertThat(seenHeaders["s1"]?.quality).isEqualTo("original")

            // 2. Subsequent Range request carries If-Range: "v1-orig"; server answers 200 with "v2-lossless" ->
            //    interceptor MUST throw StreamRepresentationChangedIOException AND keep "v1-orig" in etags!
            var thrown: StreamRepresentationChangedIOException? = null
            try {
                client.newCall(Request.Builder().url(url).header("Range", "bytes=10-").build()).execute().use { }
            } catch (ex: StreamRepresentationChangedIOException) {
                thrown = ex
            }
            assertThat(thrown).isNotNull()
            assertThat(thrown!!.songId).isEqualTo("s1")
            assertThat(thrown.urlKey).isEqualTo(url)
            assertThat(seenIfRanges[1]).isEqualTo("\"v1-orig\"")
            assertThat(etags[url]).isEqualTo("\"v1-orig\"") // MUST NOT be overwritten with "v2-lossless" before reload!

            // 3. Cause-chain detection finds StreamRepresentationChangedIOException even when wrapped by ExoPlayer
            val wrapped = IOException("datasource open failed", thrown)
            assertThat(isRepresentationChangedError(wrapped)).isTrue()
            assertThat(findRepresentationChangedError(wrapped)).isSameInstanceAs(thrown)
            assertThat(isRepresentationChangedError(IOException("transient blip"))).isFalse()

            // 4. When shouldGuard is false (legacy server without sonusRenditions), If-Range is NOT sent
            guardEnabled.set(false)
            client.newCall(Request.Builder().url(url).header("Range", "bytes=10-").build()).execute().use { res ->
                assertThat(res.code).isEqualTo(200)
            }
            assertThat(seenIfRanges[2]).isNull()

            server.close()
            thread.join(2000)
        }
    }

    @Test
    fun etagStoreDropsTheLeastRecentlyUsedNotThePlayingSong() {
        // Review 4 §1.1: the store used to be cleared whole once it held 256 URLs, taking the playing song's guard
        // with it. Now only the least recently used entry goes, and every guarded request reads (so refreshes) its own.
        val store = newStreamEtagStore(max = 3)
        store["playing"] = "\"p\""
        store["a"] = "\"a\""
        store["b"] = "\"b\""
        assertThat(store["playing"]).isEqualTo("\"p\"") // a Range request on the playing song reads its entry
        store["c"] = "\"c\""
        assertThat(store.keys).containsExactly("b", "playing", "c") // "a", least recently used, went
        repeat(10) { i ->
            assertThat(store["playing"]).isEqualTo("\"p\"")
            store["other$i"] = "\"o$i\""
        }
        assertThat(store["playing"]).isEqualTo("\"p\"")
        assertThat(store.size).isEqualTo(3)
    }
}
