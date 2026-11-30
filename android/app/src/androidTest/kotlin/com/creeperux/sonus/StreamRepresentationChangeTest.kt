package com.creeperux.sonus

import android.content.Context
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.HttpDataSource
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.source.LoadEventInfo
import androidx.media3.exoplayer.source.MediaLoadData
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.creeperux.sonus.core.StreamHeaderInfo
import com.creeperux.sonus.playback.StreamIfRangeInterceptor
import com.creeperux.sonus.playback.StreamLoadErrorHandlingPolicy
import com.creeperux.sonus.playback.StreamRepresentationChangedIOException
import com.creeperux.sonus.playback.findRepresentationChangedError
import com.google.common.truth.Truth.assertThat
import okhttp3.OkHttpClient
import org.junit.Test
import org.junit.runner.RunWith
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.PI
import kotlin.math.sin

/**
 * End-to-end test with a REAL [ExoPlayer] + [OkHttpDataSource] + local loopback HTTP server proving review3 §1.3:
 * when the server switches a stream's ETag mid-playback (e.g. a pending rendition finishes generating),
 * [StreamIfRangeInterceptor] preserves the old ETag, [StreamLoadErrorHandlingPolicy] blocks ExoPlayer from retrying
 * with the new ETag (zero 206 byte splicing!), and `onPlayerError` clears the stale ETag and cleanly reloads at the
 * current playback/seek timestamp.
 */
@OptIn(UnstableApi::class)
@RunWith(AndroidJUnit4::class)
class StreamRepresentationChangeTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val context: Context get() = instrumentation.targetContext

    private data class RecordedRequest(
        val range: String?,
        val ifRange: String?,
        val status: Int,
        val etag: String,
    )

    @Test
    fun realExoPlayerDoesNotSpliceOnEtagChangeAndReloadsCleanlyAtPosition() {
        val wavV1 = buildPcmWav(seconds = 12, freqHz = 440.0)
        val wavV2 = buildPcmWav(seconds = 12, freqHz = 880.0)
        val switchedToV2 = AtomicBoolean(false)
        val recorded = CopyOnWriteArrayList<RecordedRequest>()

        ServerSocket(0, 16, InetAddress.getByName("127.0.0.1")).use { server ->
            val serverThread = Thread {
                while (!server.isClosed) {
                    val sock = try { server.accept() } catch (_: IOException) { break }
                    Thread {
                        sock.use { s ->
                            try {
                                val reader = s.getInputStream().bufferedReader()
                                val requestLine = reader.readLine() ?: return@Thread
                                if (!requestLine.startsWith("GET ")) return@Thread
                                var rangeHeader: String? = null
                                var ifRangeHeader: String? = null
                                while (true) {
                                    val line = reader.readLine() ?: break
                                    if (line.isEmpty()) break
                                    when {
                                        line.startsWith("Range:", ignoreCase = true) -> rangeHeader = line.substringAfter(':').trim()
                                        line.startsWith("If-Range:", ignoreCase = true) -> ifRangeHeader = line.substringAfter(':').trim()
                                    }
                                }

                                val isV2 = switchedToV2.get()
                                val activeBody = if (isV2) wavV2 else wavV1
                                val activeEtag = if (isV2) "\"v2-lossless\"" else "\"v1-orig\""
                                val activeQuality = if (isV2) "lossless" else "original"

                                // Match server If-Range semantics: strong ETag mismatch forces 200 OK full body
                                val ifRangeMatches = ifRangeHeader == null || ifRangeHeader == activeEtag
                                var start = 0
                                var end = activeBody.size - 1
                                val sendPartial = rangeHeader != null && rangeHeader.startsWith("bytes=") && ifRangeMatches
                                if (sendPartial) {
                                    val parts = rangeHeader.removePrefix("bytes=").split("-")
                                    start = parts[0].toIntOrNull() ?: 0
                                    if (parts.size > 1 && parts[1].isNotEmpty()) {
                                        end = minOf(activeBody.size - 1, parts[1].toInt())
                                    }
                                }

                                val status = if (sendPartial) 206 else 200
                                recorded += RecordedRequest(rangeHeader, ifRangeHeader, status, activeEtag)
                                val sliceLen = end - start + 1
                                val headers = buildString {
                                    append(if (status == 206) "HTTP/1.1 206 Partial Content\r\n" else "HTTP/1.1 200 OK\r\n")
                                    append("Content-Type: audio/wav\r\n")
                                    append("Accept-Ranges: bytes\r\n")
                                    append("ETag: $activeEtag\r\n")
                                    append("X-Sonus-Quality: $activeQuality\r\n")
                                    append("X-Sonus-Format: wav\r\n")
                                    if (status == 206) append("Content-Range: bytes $start-$end/${activeBody.size}\r\n")
                                    append("Content-Length: $sliceLen\r\n")
                                    append("Connection: close\r\n\r\n")
                                }
                                val out = s.getOutputStream()
                                out.write(headers.toByteArray())
                                // On the initial v1 request, send 256 KB promptly so ExoPlayer reaches STATE_READY,
                                // then trickle slowly so seeking to 9 s forces a real Range request with If-Range.
                                if (!isV2 && start == 0) {
                                    val fast = minOf(256 * 1024, sliceLen)
                                    out.write(activeBody, start, fast)
                                    out.flush()
                                    var off = start + fast
                                    while (off <= end) {
                                        Thread.sleep(120)
                                        val chunk = minOf(16 * 1024, end - off + 1)
                                        out.write(activeBody, off, chunk)
                                        out.flush()
                                        off += chunk
                                    }
                                } else {
                                    out.write(activeBody, start, sliceLen)
                                    out.flush()
                                }
                            } catch (_: Throwable) {
                                // Client closed socket on seek/reload
                            }
                        }
                    }.apply { isDaemon = true; start() }
                }
            }.apply { isDaemon = true; start() }

            val etags = ConcurrentHashMap<String, String>()
            val headersMap = ConcurrentHashMap<String, StreamHeaderInfo>()
            val url = "http://127.0.0.1:${server.localPort}/rest/stream.view?id=s1&sonusQuality=lossless"
            val http = OkHttpClient.Builder()
                .addNetworkInterceptor(
                    StreamIfRangeInterceptor(
                        streamEtags = etags,
                        shouldGuard = { true },
                        onStreamHeaders = { id, info -> headersMap[id] = info },
                    ),
                )
                .build()

            val initialReady = CountDownLatch(1)
            val repChangedLatch = CountDownLatch(1)
            val reloadedReady = CountDownLatch(1)
            val etagAtErrorTime = AtomicReference<String?>(null)
            val reloadPosMs = AtomicReference<Long>(0L)
            val finalPosMs = AtomicReference<Long>(0L)
            val sawOtherError = AtomicReference<Throwable?>(null)
            val reloadedOnce = AtomicBoolean(false)

            val playerRef = AtomicReference<ExoPlayer?>(null)
            try {
                instrumentation.runOnMainSync {
                    val exo = ExoPlayer.Builder(context)
                        .setMediaSourceFactory(
                            DefaultMediaSourceFactory(OkHttpDataSource.Factory(http))
                                .setLoadErrorHandlingPolicy(StreamLoadErrorHandlingPolicy()),
                        )
                        .build()
                    exo.volume = 0f // silent background test
                    exo.addListener(object : Player.Listener {
                        override fun onPlaybackStateChanged(playbackState: Int) {
                            if (playbackState == Player.STATE_READY) {
                                if (!reloadedOnce.get()) {
                                    initialReady.countDown()
                                } else {
                                    finalPosMs.set(exo.currentPosition)
                                    reloadedReady.countDown()
                                }
                            }
                        }

                        override fun onPlayerError(error: PlaybackException) {
                            val changed = findRepresentationChangedError(error)
                            if (changed != null && reloadedOnce.compareAndSet(false, true)) {
                                // Old ETag MUST still be intact when onPlayerError runs (never overwritten with v2!)
                                etagAtErrorTime.set(etags[url])
                                val pos = exo.currentPosition
                                reloadPosMs.set(pos)
                                etags.remove(changed.urlKey)
                                repChangedLatch.countDown()
                                exo.setMediaItem(MediaItem.Builder().setMediaId("s1").setUri(url).build(), pos)
                                exo.prepare()
                                exo.playWhenReady = false
                            } else {
                                sawOtherError.set(error)
                            }
                        }
                    })
                    playerRef.set(exo)
                    exo.setMediaItem(MediaItem.Builder().setMediaId("s1").setUri(url).build())
                    exo.prepare()
                    exo.playWhenReady = false
                }

                assertThat(initialReady.await(15, TimeUnit.SECONDS)).isTrue()
                assertThat(etags[url]).isEqualTo("\"v1-orig\"")

                // Switch server representation to v2 mid-stream and seek far past the initial 256 KB buffer
                switchedToV2.set(true)
                instrumentation.runOnMainSync { playerRef.get()!!.seekTo(9_000L) }

                // 1. onPlayerError MUST fire with StreamRepresentationChangedIOException (no silent retry/splice!)
                assertThat(repChangedLatch.await(15, TimeUnit.SECONDS)).isTrue()
                assertThat(etagAtErrorTime.get()).isEqualTo("\"v1-orig\"")

                // 2. Clean reload MUST reach STATE_READY on v2 at ~9 s
                assertThat(reloadedReady.await(15, TimeUnit.SECONDS)).isTrue()
                assertThat(sawOtherError.get()).isNull()
                assertThat(finalPosMs.get()).isAtLeast(8_500L)
                assertThat(finalPosMs.get()).isAtMost(9_500L)
                assertThat(etags[url]).isEqualTo("\"v2-lossless\"")
                assertThat(headersMap["s1"]?.quality).isEqualTo("lossless")

                // 3. Prove ZERO 206 splice happened on v2 before the clean reload (every v2 request before the clean
                //    byte-0 reload must be 200 OK triggered by If-Range: "v1-orig", never 206 with If-Range: "v2-lossless")
                val mismatchIdx = recorded.indexOfFirst { it.ifRange == "\"v1-orig\"" && it.status == 200 && it.etag == "\"v2-lossless\"" }
                assertThat(mismatchIdx).isAtLeast(1)
                val nextReq = recorded.getOrNull(mismatchIdx + 1)
                assertThat(nextReq).isNotNull()
                assertThat(nextReq!!.ifRange).isNull() // clean reload starts fresh, NOT a retry carrying v2 If-Range!
            } finally {
                instrumentation.runOnMainSync { playerRef.get()?.release() }
                server.close()
                serverThread.join(2000)
            }
        }
    }

    @Test
    fun loadErrorPolicyDisablesRetryOnlyForRepresentationChange() {
        val policy = StreamLoadErrorHandlingPolicy()
        val url = "http://127.0.0.1:8080/rest/stream.view?id=s1&sonusQuality=lossless"
        val spec = DataSpec.Builder().setUri(url).build()
        val changed = StreamRepresentationChangedIOException("s1", url)
        val wrapped = HttpDataSource.HttpDataSourceException.createForIOException(
            changed,
            spec,
            HttpDataSource.HttpDataSourceException.TYPE_OPEN,
        )
        val loadEvent = LoadEventInfo(1L, spec, spec.uri, emptyMap(), 0L, 0L, 0L)
        val mediaLoad = MediaLoadData(C.DATA_TYPE_MEDIA)

        assertThat(
            policy.getRetryDelayMsFor(LoadErrorHandlingPolicy.LoadErrorInfo(loadEvent, mediaLoad, wrapped, 1)),
        ).isEqualTo(C.TIME_UNSET)

        assertThat(
            policy.getRetryDelayMsFor(LoadErrorHandlingPolicy.LoadErrorInfo(loadEvent, mediaLoad, IOException("blip"), 1)),
        ).isNotEqualTo(C.TIME_UNSET)
    }

    /**
     * Proves review3 §1.2 on real [ExoPlayer]: when a request with `timeOffset` receives a seekable non-`transcode`
     * full-file response (e.g. a rendition finished generating), clearing `transcodeOffsetSec` and seeking via Range
     * lands at the requested timestamp instead of playing from 0:00 with a bogus displayed offset.
     */
    @Test
    fun timeOffsetOnReadySeekableResponseClearsOffsetAndSeeksToTarget() {
        val fullWav = buildPcmWav(seconds = 12, freqHz = 523.25)
        ServerSocket(0, 16, InetAddress.getByName("127.0.0.1")).use { server ->
            val serverThread = Thread {
                while (!server.isClosed) {
                    val sock = try { server.accept() } catch (_: IOException) { break }
                    Thread {
                        sock.use { s ->
                            try {
                                val reader = s.getInputStream().bufferedReader()
                                val reqLine = reader.readLine() ?: return@Thread
                                if (!reqLine.startsWith("GET ")) return@Thread
                                var rangeHeader: String? = null
                                while (true) {
                                    val line = reader.readLine() ?: break
                                    if (line.isEmpty()) break
                                    if (line.startsWith("Range:", ignoreCase = true)) {
                                        rangeHeader = line.substringAfter(':').trim()
                                    }
                                }
                                var start = 0
                                var end = fullWav.size - 1
                                val partial = rangeHeader != null && rangeHeader.startsWith("bytes=")
                                if (partial) {
                                    val parts = rangeHeader.removePrefix("bytes=").split("-")
                                    start = parts[0].toIntOrNull() ?: 0
                                    if (parts.size > 1 && parts[1].isNotEmpty()) {
                                        end = minOf(fullWav.size - 1, parts[1].toInt())
                                    }
                                }
                                val status = if (partial) 206 else 200
                                val sliceLen = end - start + 1
                                val headers = buildString {
                                    append(if (status == 206) "HTTP/1.1 206 Partial Content\r\n" else "HTTP/1.1 200 OK\r\n")
                                    append("Content-Type: audio/wav\r\n")
                                    append("Accept-Ranges: bytes\r\n")
                                    append("ETag: \"ready-rendition-v2\"\r\n")
                                    append("X-Sonus-Quality: high\r\n")
                                    append("X-Sonus-Format: wav\r\n")
                                    if (status == 206) append("Content-Range: bytes $start-$end/${fullWav.size}\r\n")
                                    append("Content-Length: $sliceLen\r\n")
                                    append("Connection: close\r\n\r\n")
                                }
                                val out = s.getOutputStream()
                                out.write(headers.toByteArray())
                                out.write(fullWav, start, sliceLen)
                                out.flush()
                            } catch (_: Throwable) {
                            }
                        }
                    }.apply { isDaemon = true; start() }
                }
            }.apply { isDaemon = true; start() }

            val etags = ConcurrentHashMap<String, String>()
            val headersMap = ConcurrentHashMap<String, StreamHeaderInfo>()
            val http = OkHttpClient.Builder()
                .addNetworkInterceptor(
                    StreamIfRangeInterceptor(
                        streamEtags = etags,
                        shouldGuard = { true },
                        onStreamHeaders = { id, info -> headersMap[id] = info },
                    ),
                )
                .build()

            val url = "http://127.0.0.1:${server.localPort}/rest/stream.view?id=s2&sonusQuality=high&timeOffset=7"
            var transcodeOffsetSec = 7.0
            val soughtReady = CountDownLatch(1)
            val finalPosMs = AtomicReference(0L)
            val finalOffset = AtomicReference(-1.0)
            val playerRef = AtomicReference<ExoPlayer?>(null)
            val soughtOnce = AtomicBoolean(false)

            try {
                instrumentation.runOnMainSync {
                    val exo = ExoPlayer.Builder(context)
                        .setMediaSourceFactory(
                            DefaultMediaSourceFactory(OkHttpDataSource.Factory(http))
                                .setLoadErrorHandlingPolicy(StreamLoadErrorHandlingPolicy()),
                        )
                        .build()
                    exo.volume = 0f
                    exo.addListener(object : Player.Listener {
                        override fun onPlaybackStateChanged(playbackState: Int) {
                            if (playbackState == Player.STATE_READY) {
                                val q = headersMap["s2"]?.quality
                                if (transcodeOffsetSec > 0.0 && q != null && q != "transcode" && exo.isCurrentMediaItemSeekable && soughtOnce.compareAndSet(false, true)) {
                                    val want = transcodeOffsetSec
                                    transcodeOffsetSec = 0.0
                                    exo.seekTo((want * 1000).toLong())
                                } else if (soughtOnce.get()) {
                                    finalPosMs.set(exo.currentPosition)
                                    finalOffset.set(transcodeOffsetSec)
                                    soughtReady.countDown()
                                }
                            }
                        }
                    })
                    playerRef.set(exo)
                    exo.setMediaItem(MediaItem.Builder().setMediaId("s2").setUri(url).build())
                    exo.prepare()
                    exo.playWhenReady = false
                }

                assertThat(soughtReady.await(15, TimeUnit.SECONDS)).isTrue()
                assertThat(finalOffset.get()).isEqualTo(0.0)
                assertThat(finalPosMs.get()).isAtLeast(6_500L)
                assertThat(finalPosMs.get()).isAtMost(7_500L)
            } finally {
                instrumentation.runOnMainSync { playerRef.get()?.release() }
                server.close()
                serverThread.join(2000)
            }
        }
    }

    private fun buildPcmWav(seconds: Int, freqHz: Double): ByteArray {
        val sampleRate = 44_100
        val channels = 2
        val bitsPerSample = 16
        val totalFrames = sampleRate * seconds
        val dataBytes = totalFrames * channels * (bitsPerSample / 8)
        val out = ByteArrayOutputStream(44 + dataBytes)
        val hdr = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN)
        hdr.put("RIFF".toByteArray())
        hdr.putInt(36 + dataBytes)
        hdr.put("WAVEfmt ".toByteArray())
        hdr.putInt(16)
        hdr.putShort(1) // PCM
        hdr.putShort(channels.toShort())
        hdr.putInt(sampleRate)
        hdr.putInt(sampleRate * channels * (bitsPerSample / 8))
        hdr.putShort((channels * (bitsPerSample / 8)).toShort())
        hdr.putShort(bitsPerSample.toShort())
        hdr.put("data".toByteArray())
        hdr.putInt(dataBytes)
        out.write(hdr.array())

        val samples = ByteBuffer.allocate(dataBytes).order(ByteOrder.LITTLE_ENDIAN)
        for (i in 0 until totalFrames) {
            val v = (sin(2.0 * PI * freqHz * i / sampleRate) * 12000.0).toInt().toShort()
            samples.putShort(v)
            samples.putShort(v)
        }
        out.write(samples.array())
        return out.toByteArray()
    }
}
