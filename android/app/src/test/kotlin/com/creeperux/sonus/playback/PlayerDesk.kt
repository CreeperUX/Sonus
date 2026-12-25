package com.creeperux.sonus.playback

import android.content.Context
import android.content.Intent
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Looper
import android.os.SystemClock
import androidx.media3.common.Format
import androidx.media3.common.Player
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.DefaultAudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioSink
import androidx.test.core.app.ApplicationProvider
import com.creeperux.sonus.core.Album
import com.creeperux.sonus.core.LibrarySnapshot
import com.creeperux.sonus.core.SubsonicClient
import com.creeperux.sonus.core.connect.PlaybackSession
import com.creeperux.sonus.core.connect.SessionClient
import com.creeperux.sonus.core.connect.SessionReply
import com.creeperux.sonus.data.Settings
import com.creeperux.sonus.session.MusicSession
import com.creeperux.sonus.session.SessionLink
import com.creeperux.sonus.session.Toast
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assume.assumeTrue
import org.robolectric.Shadows.shadowOf
import org.robolectric.shadows.ShadowSystemClock
import java.io.File
import java.net.HttpURLConnection
import java.net.ServerSocket
import java.net.URI
import java.nio.ByteBuffer
import java.time.Duration
import java.util.UUID

/**
 * The app's player with the demo server, on the computer: the real ExoPlayer in Robolectric, whose sound output is a sink
 * that takes the music at the pace it would sound and throws it away. The clock runs [SPEED] times as fast, the server's
 * (demo-hook.mjs) and this process's (Robolectric's, turned by [run]). Needs node, as core's DemoServerTest does.
 *
 * @param connect with the user's session (Sonus Connect), or as with a server that has none.
 * @param old the server says nothing of what it can do beyond the first version 2, and has no numbers for plays.
 * @param graceMs how long the session waits for a device that lost its connection, in real time.
 */
class PlayerDesk(connect: Boolean = true, old: Boolean = false, graceMs: Int = 60_000) : AutoCloseable {
    private val context: Context = ApplicationProvider.getApplicationContext()
    private val port = ServerSocket(0).use { it.localPort }
    private val server: Process
    val base = "http://127.0.0.1:$port"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private val settings = Settings(context.getSharedPreferences("desk-${UUID.randomUUID()}", Context.MODE_PRIVATE))
    val playback = LocalPlayback(context, settings, SubsonicClient.Shared, scope, PacedOutput(context))
    val toasts = mutableListOf<Toast>()
    lateinit var music: MusicSession
        private set
    var link: SessionLink? = null
        private set
    private var other: SessionClient? = null
    @Volatile
    private var ticked = SystemClock.elapsedRealtime() to System.nanoTime() // the app's clock after the last tick, and when that was
    private var refused = false // the server does not let this device in

    init {
        val repo = File("../..").canonicalFile
        val hook = File("src/test/resources/demo-hook.mjs").toURI().toString()
        val started = runCatching {
            ProcessBuilder("node", "--import", hook, File(repo, "tools/demo-server/demo-server.mjs").path, "$port").redirectErrorStream(true).also {
                it.environment()["SONUS_TEST_SPEED"] = "$SPEED"
                it.environment()["SONUS_DEMO_CONNECT_GRACE"] = "$graceMs"
                if (old) it.environment()["SONUS_TEST_OLD"] = "1"
            }.start()
        }.getOrNull()
        assumeTrue("node is on the PATH", started != null)
        server = started!!
        try {
            val said = server.inputStream.bufferedReader().readLine().orEmpty()
            check(said.contains("demo server")) { said }
            music = wait { MusicSession(client("Sonus (Test)"), scope).also { it.start() } }
            scope.launch { music.toast.collect { toasts += it } }
            playback.attach(music)
            if (connect) {
                link = SessionLink(context, music, playback, "test-player-01", "手机", "phone", "Sonus test", scope, ::exactly).also {
                    playback.attachLink(it)
                    it.start()
                }
                until("connected") { link!!.isConnected }
            }
            run(1) // everybody listens
        } catch (e: Throwable) {
            server.destroy() // nobody will close what was not made
            throw e
        }
    }

    private suspend fun client(name: String) = SubsonicClient(SubsonicClient.signIn(base, "demo", "demo", name), name).also { it.connect() }

    /** The app's clock, also between two ticks: what the server says of its own clock comes at any time, and is reckoned with then. */
    private fun exactly(): Long = ticked.let { (at, since) -> at + minOf((System.nanoTime() - since) * SPEED / 1_000_000, 15 * SPEED) }

    /** Time goes on, for the app and (as fast) for the server. */
    private fun tick() {
        Thread.sleep(2)
        val now = System.nanoTime()
        val passed = (now - ticked.second) / 1_000_000
        if (passed < 1) return
        // (the test was busy itself: the player is not hurried past what it waits for, the network's answers)
        var left = minOf(passed, 15) * SPEED
        ticked = SystemClock.elapsedRealtime() + left to if (passed > 15) now else ticked.second + passed * 1_000_000 // (what is left of it counts next time)
        while (left > 0) { // in small steps, as the player looks at its clock
            val step = minOf(left, 50)
            ShadowSystemClock.advanceBy(Duration.ofMillis(step))
            shadowOf(Looper.getMainLooper()).idle()
            left -= step
        }
    }

    /** So many seconds pass. */
    fun run(seconds: Int) = run(seconds.toDouble())

    fun run(seconds: Double) {
        val until = SystemClock.elapsedRealtime() + (seconds * 1000).toLong()
        while (SystemClock.elapsedRealtime() < until) tick()
    }

    fun until(what: String, within: Int = 400, condition: () -> Boolean) {
        val until = SystemClock.elapsedRealtime() + within * 1000L
        while (!condition()) {
            if (SystemClock.elapsedRealtime() > until) throw AssertionError("waited $within s for: $what; ${describe()}")
            tick()
        }
    }

    fun describe() = "player ${playback.state.value.status} ${playback.state.value.trackId} at ${playback.position.value} " +
        "(${playback.state.value.error}), connected ${link?.isConnected}, session ${link?.session?.let { "${it.current?.key} play ${it.play} rev ${it.rev} playing ${it.playing} at ${it.positionMs}" }}, said ${toasts.map { it.text }}"

    fun <T> wait(block: suspend () -> T): T {
        val answer = scope.async { block() }
        while (!answer.isCompleted) tick()
        return answer.getCompleted()
    }

    /** Another device of the same user. */
    fun other(): SessionClient = other ?: wait {
        SessionClient(client("Sonus (Desk)"), "test-desk-0001", "书房电脑", "desktop", clientLabel = "Sonus test").also { it.start() }
    }.also { o ->
        other = o
        until("the other device is connected") { o.connected.value }
    }

    fun ask(action: String, fields: JsonObject = JsonObject(emptyMap())): SessionReply = wait { other().command(action, fields) }

    private fun hook(path: String): JsonObject = Json.parseToJsonElement(URI("$base/__test/$path").toURL().readText()).jsonObject

    /** The server's connections: gone, or back. */
    fun offline(on: Boolean) {
        hook("offline?on=${if (on) 1 else 0}")
        val l = link ?: return
        until("the connection is ${if (on) "gone" else "back"}") {
            if (!on) l.client.reconnectNow()
            l.isConnected != on
        }
    }

    /** The songs' streams break off until somebody asks whether the server is there. */
    fun breakStreams() {
        hook("break")
    }

    /** The server takes requests and answers none. */
    fun hang() {
        hook("hang")
    }

    /** What this device's connection to the session carries goes nowhere, and nobody is told. [heardThere]: the server still
     *  hears this device, only its answers are lost. */
    fun deadLine(heardThere: Boolean = false) {
        hook(if (heardThere) "mute" else "dead")
    }

    /** The connection it makes next brings the session as it is then, and nothing after that: the server hears this device. */
    fun nextLineOnlyWelcomes() {
        hook("mute?next=1")
    }

    /** The music stops here by itself, as when the server cannot be reached or the sound output fails (rule T9). (They can be:
     *  what would begin again is heard.) */
    fun stopsByItself() {
        LocalPlayback::class.java.getDeclaredMethod("giveUp", String::class.java).apply { isAccessible = true }.invoke(playback, "停在这里。")
        check(!sounds && status == PlayerStatus.Error) { describe() }
    }

    /** The headphones are pulled out. */
    fun unplug() {
        context.sendBroadcast(Intent(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
        shadowOf(Looper.getMainLooper()).idle()
    }

    /** Another app takes the sound for good. */
    fun takeSound() {
        val asked = shadowOf(context.getSystemService(AudioManager::class.java)).lastAudioFocusRequest.audioFocusRequest
        val listener = AudioFocusRequest::class.java.getDeclaredMethod("getOnAudioFocusChangeListener").apply { isAccessible = true }
        (listener.invoke(asked) as AudioManager.OnAudioFocusChangeListener).onAudioFocusChange(AudioManager.AUDIOFOCUS_LOSS)
        shadowOf(Looper.getMainLooper()).idle()
    }

    /** No song's file is there. */
    fun noFiles() {
        hook("bad?on=1")
    }

    /** That method answers so many (real) ms later. */
    fun slow(method: String, ms: Int) {
        hook("slow?m=$method&ms=$ms")
    }

    /** What this device says to the session takes so many seconds to get there, and as many back. */
    fun farAway(seconds: Double) {
        hook("far?ms=${(seconds * 1000 / SPEED).toInt()}")
    }

    /** The answer to that command comes so many seconds after its turn: what the server says next is there before. */
    fun lateAnswer(command: String, seconds: Double) {
        hook("late?m=$command&ms=${(seconds * 1000 / SPEED).toInt()}")
    }

    /** What this device says comes to the server one by one, so many seconds apart, though it was said at once. */
    fun oneByOne(seconds: Double) {
        hook("gap?ms=${(seconds * 1000 / SPEED).toInt()}")
    }

    /** The server's clock is so many seconds from where it would be, and nobody is told. */
    fun serverClockIsOff(seconds: Double) {
        hook("drift?ms=${(seconds * 1000).toInt()}")
    }

    /** What the server says to this device comes in at so many bytes a second, no more. */
    fun thinLine(bytesPerSecond: Int) {
        hook("thin?bytes=${bytesPerSecond * SPEED}")
    }

    /** How many commands wait here for a connection. */
    val waiting: Int get() = (SessionLink::class.java.getDeclaredField("given").apply { isAccessible = true }.get(link) as Collection<*>).size

    fun refuse(method: String) {
        hook("refuse?m=$method&on=1")
    }

    /** What this device said to the session: "playing", "paused", "ended", "next" … */
    val saidToSession: List<String>
        get() = hook("said")["said"]!!.jsonArray.map { it.jsonObject }.filter { it["device"]!!.jsonPrimitive.content == "test-player-01" }.map { it["what"]!!.jsonPrimitive.content }

    /** The app goes to the background, or comes to the front (the process has no activities here). */
    fun background(on: Boolean) {
        SessionLink::class.java.getDeclaredField("foreground").apply { isAccessible = true }.set(link, !on)
        SessionLink::class.java.getDeclaredMethod("keepOrSleep").apply { isAccessible = true }.invoke(link)
    }

    /** A second client of the same user, for what another device does to playlists. */
    fun elsewhere(): SubsonicClient = wait { client("Sonus (Desk)") }

    /** This device's connection to the session breaks (nothing else does), and cannot come back before [connectAgain]. */
    fun cutConnect() {
        refused = true
        hook("connect2/drop?device=test-player-01&hold=${3_600_000L * SPEED}")
        until("the connection is gone") { !link!!.isConnected }
    }

    /** This device's connection to the session breaks (or there is none now): the server does not let it in for so many seconds. */
    fun refuseConnect(seconds: Int) {
        refused = true
        hook("connect2/drop?device=test-player-01&hold=${seconds * 1_000}")
    }

    fun connectAgain() {
        refused = true // (one it has by now breaks, too)
        letIn()
        connected()
    }

    /** The server lets this device in, if it did not. */
    fun letIn() {
        if (refused) hook("connect2/drop?device=test-player-01&hold=1")
        refused = false
    }

    /** (One that is dead before it opens is given up after 30 s of real time.) */
    fun connected() = until("connected again", within = 400 + 35 * SPEED.toInt()) {
        link!!.client.reconnectNow() // (it would wait up to 30 s of real time)
        link!!.isConnected
    }

    /** This device gives up its connection, over which no answer comes, and has another one. */
    fun anotherLine() {
        val before = link!!.client.view.value.welcome
        until("another connection") {
            link!!.client.reconnectNow()
            link!!.isConnected && link!!.client.view.value.welcome > before
        }
    }

    val session: PlaybackSession get() = PlaybackSession.parse(hook("connect2?u=demo")["session"])!!

    /** The plays the session's server counted, and those that were scrobbled as counted. */
    val counted: List<String> get() = hook("log")["plays"]!!.jsonArray.map { it.jsonObject["id"]?.jsonPrimitive?.content ?: it.jsonObject["trackId"]!!.jsonPrimitive.content }
    val scrobbled: List<String>
        get() = hook("log")["scrobbles"]!!.jsonArray.map { it.jsonObject }.filter { it["submission"]!!.jsonPrimitive.content == "true" }.map { it["id"]!!.jsonPrimitive.content }

    private val library get() = music.lib
    fun title(id: String) = library.track(id)!!.title
    fun seconds(id: String) = library.track(id)!!.duration.toInt()

    /** An album of three songs or more, the first ones short. */
    val album: Album by lazy {
        library.albums.filter { it.trackIds.size >= 3 && it.id != broken.first.id }.minBy { a -> a.trackIds.take(2).sumOf(::seconds) }
    }

    /** An album with a song whose file is gone, and its place there (not the first one). */
    val broken: Pair<Album, Int> by lazy {
        val gone = goneSong ?: library.albums.flatMap { it.trackIds.drop(1).dropLast(1) }.first(::isGone).also { goneSong = it }
        library.album(library.track(gone)!!.albumId)!!.let { it to it.trackIds.indexOf(gone) }
    }

    private fun isGone(id: String): Boolean {
        val c = URI(music.client.streamUrl(id)).toURL().openConnection() as HttpURLConnection
        c.requestMethod = "HEAD"
        return (c.responseCode >= 400).also { c.disconnect() }
    }

    /** Every time the player begins to sound, or stops, from now on. */
    fun sound(): List<Boolean> = mutableListOf<Boolean>().also { sound ->
        playback.exo.addListener(object : Player.Listener {
            override fun onIsPlayingChanged(isPlaying: Boolean) {
                sound += isPlaying
            }
        })
    }

    /** Every place the player was made to go to from now on. */
    fun jumps(): List<String> = mutableListOf<String>().also { jumps ->
        playback.exo.addListener(object : Player.Listener {
            override fun onPositionDiscontinuity(from: Player.PositionInfo, to: Player.PositionInfo, reason: Int) {
                if (reason == Player.DISCONTINUITY_REASON_SEEK) jumps += "${from.positionMs} to ${to.positionMs}"
            }
        })
    }

    fun playAlbum(a: Album = album, at: Int = 0) {
        val (ctx, ids) = music.contextOf("album", a.id)
        playback.play(ctx, ids, ids[at], startIndex = at)
    }

    val status: PlayerStatus get() = playback.state.value.status
    val song: String? get() = playback.state.value.trackId
    val position: Double get() = playback.position.value
    val sounds: Boolean get() = playback.exo.isPlaying

    fun untilPlaying(id: String) = until("$id plays") { status == PlayerStatus.Playing && song == id && sounds }

    /** The app's library as it was before that song came to the server. */
    fun forget(id: String) {
        val field = MusicSession::class.java.getDeclaredField("library").apply { isAccessible = true }
        @Suppress("UNCHECKED_CAST")
        val flow = field.get(music) as MutableStateFlow<LibrarySnapshot>
        flow.value = library.run { LibrarySnapshot(tracks.filter { it.id != id }, albums, artists) }
    }

    override fun close() {
        runCatching { wait { other?.close(); link?.close() } }
        playback.attach(null)
        playback.exo.release()
        scope.cancel()
        server.destroy()
        server.waitFor()
    }

    companion object {
        /** The demo server's catalogue is always the same: looked for once. */
        private var goneSong: String? = null

        /** How many times as fast the clocks run (SONUS_TEST_SPEED): less on a slow machine. */
        val SPEED: Long = System.getenv("SONUS_TEST_SPEED")?.toLongOrNull()?.coerceIn(1, 100) ?: 16
    }
}

/** ExoPlayer's renderers with a sink that plays to nobody, at the pace of the clock. */
private class PacedOutput(context: Context) : DefaultRenderersFactory(context) {
    override fun buildAudioSink(context: Context, enableFloatOutput: Boolean, enableAudioTrackPlaybackParams: Boolean): AudioSink =
        PacedSink(DefaultAudioSink.Builder(context).build())
}

private class PacedSink(inner: AudioSink) : ForwardingAudioSink(inner) {
    private var bytesPerSecond = 1L
    private var start = AudioSink.CURRENT_POSITION_NOT_SET
    private var written = 0L // µs
    private var played = 0L
    private var playing = false
    private var ending = false
    private var looked = 0L

    private fun look() {
        val now = SystemClock.elapsedRealtime() * 1000
        if (playing) played = minOf(written, played + now - looked)
        looked = now
    }

    override fun configure(config: AudioSink.AudioSinkConfig) {
        val f: Format = config.format
        bytesPerSecond = f.sampleRate.toLong() * f.channelCount * 2
    }

    override fun play() {
        look()
        playing = true
    }

    override fun pause() {
        look()
        playing = false
    }

    override fun handleBuffer(buffer: ByteBuffer, presentationTimeUs: Long, encodedAccessUnitCount: Int): Boolean {
        look()
        if (start == AudioSink.CURRENT_POSITION_NOT_SET) start = presentationTimeUs
        if (written - played > 1_000_000) return false
        written += buffer.remaining() * 1_000_000L / bytesPerSecond
        buffer.position(buffer.limit())
        ending = false
        return true
    }

    override fun getCurrentPositionUs(sourceEnded: Boolean): Long {
        look()
        return if (start == AudioSink.CURRENT_POSITION_NOT_SET) start else start + played
    }

    override fun handleDiscontinuity() = Unit

    override fun playToEndOfStream() {
        ending = true
    }

    override fun hasPendingData(): Boolean {
        look()
        return played < written
    }

    override fun isEnded(): Boolean = start == AudioSink.CURRENT_POSITION_NOT_SET || (ending && !hasPendingData())

    override fun flush() {
        start = AudioSink.CURRENT_POSITION_NOT_SET
        written = 0
        played = 0
        ending = false
    }

    override fun reset() = flush()
}
