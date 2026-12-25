package com.creeperux.sonus.core.connect

import com.creeperux.sonus.core.J
import com.creeperux.sonus.core.SubsonicClient
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.add
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import java.security.SecureRandom
import java.util.Base64
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * Sonus Connect version 2, the client side (docs/protocol/connect.md), as the Windows app's SessionClient: a WebSocket on
 * rest/connect?protocol=2 that shows this device the user's one playback session, its queue and devices, and carries
 * this device's commands and, while it is the active device, its reports. Once [start]ed it keeps itself connected
 * (backoff 1 s doubling to 30 s) until [stop], and says [resume]'s answer in each hello. Its state can be read from any
 * thread; it changes on OkHttp's thread, in the order the server sent it.
 *
 * @param deviceId this installation's own id ([newDeviceId], kept): a reconnect, or the next start, is the same device.
 * @param name how the other devices list this one ("小明的手机").
 * @param kind desktop, web, phone, tablet, speaker or other.
 * @param canPlay false: a remote that never plays.
 * @param clientLabel the app and its version ("Sonus 0.1.0 (Android)").
 * @param clock ms that go on evenly, also while the device sleeps: the server's time is reckoned from it.
 */
class SessionClient(
    private val client: SubsonicClient,
    val deviceId: String,
    private val name: String,
    private val kind: String = "phone",
    private val canPlay: Boolean = true,
    private val clientLabel: String = client.clientName,
    http: OkHttpClient = SubsonicClient.Shared,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    init {
        require(isValidId(deviceId)) { "A device id is 8–64 letters, digits, _ or -." }
    }

    // the server pings every 30 s; OkHttp pings too, so a dead connection is noticed from this side as well
    private val http = http.newBuilder().pingInterval(25, TimeUnit.SECONDS).readTimeout(0, TimeUnit.MILLISECONDS).build()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val sessionFlow = MutableStateFlow(PlaybackSession())
    private val queueFlow = MutableStateFlow(SessionQueue.Empty)
    private val viewFlow = MutableStateFlow(SessionView())
    private val devicesFlow = MutableStateFlow<List<SessionDevice>>(emptyList())
    private val connectedFlow = MutableStateFlow(false)
    private val errorFlow = MutableSharedFlow<Pair<String, String>>(extraBufferCapacity = 16)
    private val volumeFlow = MutableSharedFlow<VolumeAsk>(extraBufferCapacity = 8)
    private val marksFlow = MutableSharedFlow<Unit>(extraBufferCapacity = 1)
    private val waiting = ConcurrentHashMap<String, Asked>()
    private val refs = AtomicInteger()
    private val offset = AtomicLong() // the server's clock − ours, ms

    @Volatile
    private var loop: Job? = null // the one that keeps the connection; null once it is told to stop
    private var last: Job? = null // it, or the one before, which may still be saying goodbye

    @Volatile
    private var heardAt = 0L // when something last came from the server ([clock])

    @Volatile
    private var patience = ANSWER_WAIT_MS // so long nothing may come while an answer is waited for

    /** A message that is not answered yet, [size] bytes long. */
    private class Asked(val size: Int, val reply: CompletableDeferred<SessionReply> = CompletableDeferred())

    @Volatile
    private var socket: WebSocket? = null

    @Volatile
    private var givenUp: WebSocket? = null

    @Volatile
    private var wake = CompletableDeferred<Unit>()

    /** The session as last heard (kept while reconnecting). */
    val session: StateFlow<PlaybackSession> = sessionFlow.asStateFlow()
    val queue: StateFlow<SessionQueue> = queueFlow.asStateFlow()

    /** Both, and with which connection they came: for who has to know that a session is the first one after a loss. */
    val view: StateFlow<SessionView> = viewFlow.asStateFlow()
    val devices: StateFlow<List<SessionDevice>> = devicesFlow.asStateFlow()

    /** Connected and welcomed. */
    val connected: StateFlow<Boolean> = connectedFlow.asStateFlow()

    /** Errors from the server (code, message), also those answering a message that is waited for. */
    val errors: SharedFlow<Pair<String, String>> = errorFlow.asSharedFlow()

    /** Another device changed this one's volume. */
    val volumeAsked: SharedFlow<VolumeAsk> = volumeFlow.asSharedFlow()

    /** A like, a rating or a play of the user changed on the server ([ServerCan.Marks]): ask which (SubsonicClient.marks). */
    val marksChanged: SharedFlow<Unit> = marksFlow.asSharedFlow()

    /** What the server says it can do, in its latest welcome (nothing before the first one, and from older servers). */
    @Volatile
    private var abilities: Set<String> = emptySet()

    fun can(what: ServerCan): Boolean = what.word in abilities

    /** Asked on every (re)connect: what to say as `resume` (null: nothing). Called on a background thread (OkHttp's):
     *  what it reads must allow that. One that throws is left out of the hello, which goes out all the same. */
    @Volatile
    var resume: (() -> SessionResume?)? = null

    /** Asked on every (re)connect: this device's volume (0–1) and muted, said in the hello. Called on a background thread;
     *  one that throws is left out, as [resume]. */
    @Volatile
    var volumeNow: (() -> Pair<Double, Boolean>)? = null

    /** What went wrong with the connection, for the app's log: a connection that failed, a part of the hello left out.
     *  Called on a background thread. */
    @Volatile
    var onProblem: ((String) -> Unit)? = null

    /** This device is the session's active device (as last heard). */
    val isActive: Boolean get() = session.value.activeDevice == deviceId

    /** The server's clock now (ms since the Unix epoch), for [PlaybackSession.positionAt]. */
    val serverNow: Long get() = serverTimeOf(now)

    /** This device's clock now (ms), for [serverTimeOf]. */
    val now: Long get() = clock()

    /** The server's clock at that time of this device's, as far as is known by now. */
    fun serverTimeOf(here: Long): Long = here + offset.get()

    fun start() {
        if (loop != null) return
        val before = last
        val next = scope.launch(start = CoroutineStart.LAZY) {
            before?.join()
            run()
        }
        last = next
        loop = next
        next.start()
    }

    /** Tries again now rather than after the backoff (the server answers again, or the user wants something). */
    fun reconnectNow() {
        wake.complete(Unit)
    }

    /** Cuts the connection as a network loss does (no goodbye); the client then reconnects as it would. For tests. */
    fun simulateNetworkLoss() {
        socket?.cancel()
    }

    /** A command (any device): its action and fields, as in connect.md. Answers when the server applied or refused it
     *  (code "offline" without a connection, "timeout" when none came and the connection was given up). */
    suspend fun command(action: String, fields: JsonObject = JsonObject(emptyMap())): SessionReply =
        request("command", JsonObject(fields + ("action" to JsonPrimitive(action))))

    /** A report (the active device only): what really happened to the entry [key], and how long was [heard] of its play. */
    suspend fun report(event: String, key: String, positionMs: Long, rev: Long, durationMs: Long? = null, now: SessionNow? = null, heard: SessionHeard? = null): SessionReply =
        request(
            "report",
            buildJsonObject {
                put("event", event)
                put("key", key)
                put("positionMs", positionMs)
                put("rev", rev)
                if (durationMs != null) put("durationMs", durationMs)
                if (now != null) {
                    put(
                        "now",
                        buildJsonObject {
                            now.title?.let { put("title", it) }
                            now.artist?.let { put("artist", it) }
                            now.album?.let { put("album", it) }
                            now.albumId?.let { put("albumId", it) }
                            now.coverArt?.let { put("coverArt", it) }
                        },
                    )
                }
                if (heard != null) put("heard", said(heard))
            },
        )

    /** How long was heard of a play, and nothing else: on leaving a song or stopping, or of a song that is over (any device). */
    suspend fun report(heard: SessionHeard): SessionReply = request("report", buildJsonObject { put("event", "heard"); put("heard", said(heard)) })

    private fun said(h: SessionHeard) = buildJsonObject { put("play", h.play); put("trackId", h.trackId); put("ms", h.ms); put("run", h.run) }

    /** This device's own volume (0–1), on every change. */
    suspend fun device(volume: Double, muted: Boolean): SessionReply =
        request("device", buildJsonObject { put("volume", volume); put("muted", muted) })

    /**
     * Sends a message and waits for its answer. The server answers everything: when nothing at all comes for so long
     * ([patience]), the connection leads nowhere any more (the network changed, the device slept, and nothing said so). It is
     * given up then, not when its pings go unanswered, and another one is made; should it only have been slow, the next one is
     * given more time. After three times that, also when other things did come.
     */
    private suspend fun request(type: String, fields: JsonObject): SessionReply {
        val ws = socket
        if (ws == null || !connected.value) return SessionReply(false, session.value.rev, "offline", "未连接到服务器。")
        val ref = refs.incrementAndGet().toString()
        val message = JsonObject(fields + mapOf("type" to JsonPrimitive(type), "ref" to JsonPrimitive(ref))).toString()
        val asked = Asked(message.length)
        waiting[ref] = asked
        val sentAt = clock()
        try {
            if (!ws.send(message)) return SessionReply(false, session.value.rev, "offline", "未连接到服务器。")
            val outAt = sentAt + goesOutIn(waiting.values.sumOf { it.size.toLong() })
            while (true) {
                val left = givenUpAt(outAt, heardAt, patience) - clock()
                if (left <= 0) break
                val reply = withTimeoutOrNull(left) { asked.reply.await() } ?: continue
                if (reply.arrived) patience = patienceAfter(clock() - sentAt)
                return reply
            }
            if (ws === socket && ws !== givenUp) {
                givenUp = ws // (once, however many messages wait on it)
                onProblem?.invoke("no answer to a $type in ${clock() - sentAt} ms: the connection is given up")
                patience = patienceAfter(patience)
                ws.cancel()
            }
            return SessionReply(false, session.value.rev, "timeout", "服务器没有回应。")
        } finally {
            waiting.remove(ref)
        }
    }

    private fun address(): String {
        val url = client.url("connect") + "&protocol=2"
        return if (url.startsWith("https:", ignoreCase = true)) "wss:" + url.substring(6) else "ws:" + url.substring(5)
    }

    private suspend fun run() {
        val me = currentCoroutineContext()[Job]
        var wait = 1_000L
        while (scope.isActive && loop === me) {
            val closed = CompletableDeferred<Unit>()
            val opened = CompletableDeferred<Unit>()
            val listener = object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    // what the app is asked for is read first, each on its own: one that throws is left out of the
                    // hello, never the hello itself (OkHttp would fail the connection, and every reconnect after it)
                    val volume = asked("volume") { volumeNow?.invoke() }
                    val resumed = asked("resume") { resume?.invoke() }
                    val hello = buildJsonObject {
                        put("type", "hello")
                        put("deviceId", deviceId)
                        put("name", name)
                        put("kind", kind)
                        put("canPlay", canPlay)
                        put("client", clientLabel)
                        volume?.let { (volume, muted) ->
                            put("volume", Math.round(volume * 1000) / 1000.0)
                            put("muted", muted)
                        }
                        put("can", buildJsonArray { add(ServerCan.Marks.word) })
                        resumed?.let { r ->
                            put(
                                "resume",
                                buildJsonObject {
                                    put("rev", r.rev)
                                    put("playing", r.playing)
                                    put("positionMs", r.positionMs)
                                    r.key?.let { put("key", it) }
                                },
                            )
                        }
                    }
                    webSocket.send(hello.toString())
                    opened.complete(Unit)
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    heardAt = clock()
                    if (handle(text)) wait = 1_000L
                }

                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    webSocket.close(1000, null)
                    closed.complete(Unit)
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    closed.complete(Unit)
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    if (!closed.isCompleted) onProblem?.invoke("the connection failed: $t")
                    closed.complete(Unit)
                }
            }
            val ws = http.newWebSocket(Request.Builder().url(address()).build(), listener)
            socket = ws
            // (no answer at all would be waited for for ever; once it is open, the pings notice)
            val late = scope.launch {
                if (withTimeoutOrNull(OPEN_WAIT_MS) { opened.await() } != null) return@launch
                onProblem?.invoke("the server does not answer: the connection is given up")
                ws.cancel()
            }
            try {
                closed.await()
            } finally {
                late.cancel()
                socket = null
                ws.cancel()
                for (w in waiting.values) w.reply.complete(SessionReply(false, session.value.rev, "offline", "连接断开了。"))
                connectedFlow.value = false
            }
            if (loop !== me) return // (it said goodbye: no other connection)
            // the wait before the next attempt, cut short by reconnectNow()
            val woken = wake
            val early = withTimeoutOrNull(wait) { woken.await(); true } ?: false
            if (early) {
                wake = CompletableDeferred()
                wait = 1_000L
            } else {
                wait = minOf(30_000L, wait * 2)
            }
        }
    }

    /** What [read] answers for the hello; null, and said as a problem, when it throws. */
    private inline fun <T> asked(what: String, read: () -> T?): T? =
        try {
            read()
        } catch (e: Exception) {
            onProblem?.invoke("$what left out of the hello: $e")
            null
        }

    /** One message from the server; true for the welcome. */
    internal fun handle(text: String): Boolean {
        val root = try {
            Json.parseToJsonElement(text) as? JsonObject
        } catch (_: SerializationException) {
            null
        } ?: return false
        J.numOrNull(root, "serverTime")?.let { offset.set(it.toLong() - clock()) }
        when (J.str(root, "type")) {
            "welcome" -> {
                abilities = J.array(root, "can").mapNotNull { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content }.toSet()
                queueFlow.value = SessionQueue.parse(root["queue"]) ?: SessionQueue.Empty
                sessionFlow.value = PlaybackSession.parse(root["session"]) ?: PlaybackSession()
                devicesFlow.value = J.array(root, "devices").mapNotNull(SessionDevice::parse)
                viewFlow.update { SessionView(sessionFlow.value, queueFlow.value, it.welcome + 1, first = sessionFlow.value) }
                connectedFlow.value = true // (last: who sees it finds this connection's session)
                return true
            }
            "session" -> PlaybackSession.parse(root["session"])?.takeIf { it.rev >= sessionFlow.value.rev }?.let { s ->
                sessionFlow.value = s
                viewFlow.update { it.copy(session = s) }
            }
            "queue" -> SessionQueue.parse(root["queue"])?.takeIf { it.queueRev >= queueFlow.value.queueRev }?.let { q ->
                queueFlow.value = q
                viewFlow.update { it.copy(queue = q) }
            }
            "devices" -> devicesFlow.value = J.array(root, "devices").mapNotNull(SessionDevice::parse)
            "deviceCommand" -> if (J.str(root, "action") == "volume") {
                val muted = (root["muted"] as? JsonPrimitive)?.takeIf { it !is JsonNull && !it.isString }?.content?.toBooleanStrictOrNull()
                volumeFlow.tryEmit(VolumeAsk(J.numOrNull(root, "volume"), muted, J.str(root, "from").orEmpty()))
            }
            "marks" -> marksFlow.tryEmit(Unit)
            "ack" -> J.str(root, "ref")?.let { waiting[it]?.reply?.complete(SessionReply(true, J.numOrNull(root, "rev")?.toLong() ?: session.value.rev)) }
            "error" -> {
                val code = J.str(root, "code").orEmpty()
                val message = J.str(root, "message").orEmpty()
                J.str(root, "ref")?.let { waiting[it]?.reply?.complete(SessionReply(false, session.value.rev, code, message)) }
                errorFlow.tryEmit(code to message)
            }
        }
        return false
    }

    /** Connecting (or trying to). */
    val isStarted: Boolean get() = loop != null

    /**
     * A goodbye (the server then knows this device left on purpose: no grace period), then the loop stops; [start] connects
     * again (the app does both as it goes to the background and comes back), also while the goodbye is still being said.
     */
    suspend fun stop() {
        val leaving = loop ?: return
        loop = null
        socket?.close(1000, "bye")
        withContext(NonCancellable) {
            withTimeoutOrNull(100) { leaving.join() } // (the server's answer to it ends the loop)
            leaving.cancelAndJoin()
        }
    }

    /** Stops for good. */
    suspend fun close() {
        stop()
        scope.coroutineContext[Job]?.cancel()
    }

    companion object {
        const val VERSION = 2
        const val ANSWER_WAIT_MS = 10_000L
        private const val LONGEST_WAIT_MS = 30_000L
        private const val OPEN_WAIT_MS = 30_000L // for the server to take a connection

        /** A connection that carries less than this in a ms (64 kbit/s) is as good as none. */
        private const val SLOWEST_BYTES_PER_MS = 8

        /** How long nothing may come from now on, when the latest answer took so long. */
        internal fun patienceAfter(tookMs: Long): Long = (2 * tookMs).coerceIn(ANSWER_WAIT_MS, LONGEST_WAIT_MS)

        /** When a connection is given up on which a message that went out at [outAt] has no answer yet, and something else came
         *  at [heardAt] last. */
        internal fun givenUpAt(outAt: Long, heardAt: Long, patience: Long): Long = minOf(maxOf(outAt, heardAt) + patience, outAt + 3 * patience)

        /** How long so many bytes may take to go out, those that are not answered yet: a list of thousands of songs takes its time
         *  on a weak network, and nothing comes meanwhile. (How far they are cannot be seen: the system takes hundreds of KB
         *  from the socket at once.) */
        internal fun goesOutIn(unanswered: Long): Long = unanswered / SLOWEST_BYTES_PER_MS

        private val idPattern = Regex("^[A-Za-z0-9_-]{8,64}$")

        fun isValidId(id: String?) = id != null && idPattern.matches(id)

        /** A new random device id (22 characters). */
        fun newDeviceId(): String = Base64.getUrlEncoder().withoutPadding().encodeToString(ByteArray(16).also(SecureRandom()::nextBytes))

        /** The server offers version 2 (getOpenSubsonicExtensions, read when connecting). */
        fun supported(client: SubsonicClient) = client.extensionVersions[EXTENSION]?.contains(VERSION) == true

        const val EXTENSION = "sonusConnect"
    }
}
