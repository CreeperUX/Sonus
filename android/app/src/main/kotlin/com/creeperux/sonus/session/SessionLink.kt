package com.creeperux.sonus.session

import android.content.Context
import android.database.ContentObserver
import android.media.AudioManager
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings as SystemSettings
import android.util.Log
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import com.creeperux.sonus.core.PlayContext
import com.creeperux.sonus.core.PlayQueue
import com.creeperux.sonus.core.PlaybackOrder
import com.creeperux.sonus.core.connect.Command
import com.creeperux.sonus.core.connect.PlaybackSession
import com.creeperux.sonus.core.connect.ServerCan
import com.creeperux.sonus.core.connect.SessionClient
import com.creeperux.sonus.core.connect.SessionDevice
import com.creeperux.sonus.core.connect.SessionHeard
import com.creeperux.sonus.core.connect.SessionModes
import com.creeperux.sonus.core.connect.SessionNow
import com.creeperux.sonus.core.connect.SessionQueue
import com.creeperux.sonus.core.connect.SessionReply
import com.creeperux.sonus.core.connect.SessionResume
import com.creeperux.sonus.playback.LocalPlayback
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import kotlin.math.roundToInt

/**
 * Sonus Connect version 2 in the app (docs/protocol/connect.md), on a server that offers it, as the Windows app's
 * SessionService: the user has one playback session, kept on the server. Every device shows it; what the user does here
 * (play something, queue, skip, seek, change the order) is sent as a command, and the session's active device plays it.
 * This device's player plays only while it is the active device ([LocalPlayback] follows the session then, and reports
 * what really happens); the device list moves playback (a transfer).
 *
 * On Android (the user's choices): this device's volume is the system's media volume; in the background the connection
 * is kept while the session plays somewhere (this device plays it, or the notification and lock screen control another
 * device that does), and closed a minute after the session stops playing. Main thread only.
 */
class SessionLink(
    private val context: Context,
    private val music: MusicSession,
    private val playback: LocalPlayback,
    deviceId: String,
    name: String,
    kind: String,
    clientLabel: String,
    private val scope: CoroutineScope,
    clock: () -> Long = SystemClock::elapsedRealtime,
) {
    val client = SessionClient(music.client, deviceId, name, kind, canPlay = true, clientLabel = clientLabel, clock = clock)
    private val audio = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val changed = MutableStateFlow(0)
    private var appliedWelcome = 0
    private var appliedRev = -1L
    private var appliedQueueRev = -1L
    private var sentVolume = -1.0
    private var sentMuted = false
    private var foreground = true
    private var sleeping: Job? = null
    private var owes = false // the music stopped here, and the session could not be told
    private val jobs = mutableListOf<Job>()
    private var closed = false

    /** Goes up when the session, its queue, the devices or the connection changed. */
    val revision: StateFlow<Int> = changed.asStateFlow()

    val id: String get() = client.deviceId
    val isConnected: Boolean get() = client.connected.value
    val session: PlaybackSession get() = client.view.value.session
    val queue: SessionQueue get() = client.view.value.queue
    val devices: List<SessionDevice> get() = client.devices.value
    val serverNow: Long get() = client.serverNow

    /** What the server does beyond the first version 2 (none of it before the first welcome, and on older servers). */
    fun can(what: ServerCan): Boolean = client.can(what)

    /** This device plays the session (as last heard: while the link sleeps it has said goodbye, see [isAwake]). */
    val isActiveHere: Boolean get() = session.activeDevice == id

    /** Connected, or trying to be. Not in the background with nothing playing: the session is nobody's then, and a command
     *  ([send]) connects again first. */
    val isAwake: Boolean get() = client.isStarted

    /** How this device calls itself in the device list. */
    val hereName: String = if (kind == "tablet") "这台平板" else "这台手机"

    fun nameOf(id: String): String =
        if (id == this.id) hereName else devices.firstOrNull { it.id == id }?.name ?: session.lastDevice?.takeIf { it.id == id }?.name ?: "另一台设备"

    /** Where the session plays, as the player says it: "正在「书房电脑」上播放" while another device plays it, "上次在「书房电脑」播放"
     *  when none does; null while this device plays it, or when there is nothing to play. */
    val where: String?
        get() {
            val s = session
            if (s.current == null || !playback.elsewhere) return null
            val active = s.activeDevice
            if (active != null) return "正在「${nameOf(active)}」上播放"
            return s.lastDevice?.let { "上次在「${nameOf(it.id)}」播放" }
        }

    private val volumeObserver = object : ContentObserver(Handler(Looper.getMainLooper())) {
        override fun onChange(selfChange: Boolean) = sayVolume()
    }

    private val lifecycle = object : DefaultLifecycleObserver {
        override fun onStart(owner: LifecycleOwner) {
            foreground = true
            keepOrSleep()
        }

        override fun onStop(owner: LifecycleOwner) {
            foreground = false
            keepOrSleep()
        }
    }

    fun start() {
        client.resume = ::resumeState // the player is read on the main thread (LocalPlayback.resumeState)
        client.volumeNow = { volumeHere to mutedHere } // said in each hello (AudioManager may be read from any thread)
        client.onProblem = { Log.w(TAG, "Connect: $it") }
        jobs += scope.launch { client.connected.collect { onConnection(it) } }
        jobs += scope.launch { client.view.collect { apply(); keepOrSleep() } }
        jobs += scope.launch { playback.state.map { playback.playsAlone to it.isActive }.distinctUntilChanged().collect { keepOrSleep() } }
        jobs += scope.launch {
            client.devices.collect {
                changed.value++
                playback.sessionPlayer.refresh() // the playing device's volume, for the system's volume panel
            }
        }
        jobs += scope.launch { client.errors.collect { (code, message) -> onError(code, message) } }
        jobs += scope.launch {
            client.volumeAsked.collect { a ->
                a.muted?.let { setMutedHere(it) }
                a.volume?.let { setVolumeHere(it) }
            }
        }
        jobs += scope.launch { client.marksChanged.collect { music.lookForMarks() } }
        jobs += scope.launch { music.online.collect { if (it && !isConnected && client.isStarted) client.reconnectNow() } }
        context.contentResolver.registerContentObserver(SystemSettings.System.CONTENT_URI, true, volumeObserver)
        ProcessLifecycleOwner.get().lifecycle.addObserver(lifecycle)
        client.start()
    }

    suspend fun close() {
        if (closed) return
        closed = true
        ProcessLifecycleOwner.get().lifecycle.removeObserver(lifecycle)
        context.contentResolver.unregisterContentObserver(volumeObserver)
        jobs.forEach { it.cancel() }
        waits?.cancel()
        sleeping?.cancel()
        client.close()
    }

    // ---------------------------------------------------------------- staying connected in the background

    /** Connected in the foreground; in the background while the session plays somewhere, or this device by itself, else for a
     *  minute more. Without a connection the session only seems to play here when the music has stopped: that is tried to be
     *  told for ten minutes, not for ever. */
    private fun keepOrSleep() {
        if (closed) return
        val s = session
        val owed = !isConnected && isActiveHere && s.playing && !playback.state.value.isActive
        val needed = foreground || (s.playing && s.activeDevice != null && !owed) || playback.playsAlone
        if (needed || owed != owes) {
            sleeping?.cancel()
            sleeping = null
            owes = owed
        }
        if (needed) {
            if (!client.isStarted) {
                Log.i(TAG, "connect again")
                client.start()
            }
        } else if (sleeping == null && client.isStarted) {
            sleeping = scope.launch {
                delay(if (owed) 600_000 else 60_000)
                Log.i(TAG, "in the background with nothing playing: disconnect")
                sleeping = null // (it may be woken, and go to sleep again, while the goodbye is said)
                client.stop()
                changed.value++
            }
        }
    }

    // ---------------------------------------------------------------- the session, shown and followed

    /** The session or its queue changed. The first one of a connection is told apart: it need not know what this device did
     *  while there was none. */
    private fun apply() {
        val view = client.view.value
        if (closed || view.welcome == 0) return
        val s = view.session
        val q = view.queue
        val welcome = view.welcome != appliedWelcome
        if (welcome) {
            if (!isConnected) return // (it is about to be, or not any more)
            if (flying.any { it != view.welcome }) return // (what went out before has not come back yet: tell)
            decide(view.first)
        } else {
            if (q.queueRev < s.queueRev) return // the queue message comes first: wait for it when the session names a newer one
            if (s.rev == appliedRev && q.queueRev == appliedQueueRev) return
        }
        appliedWelcome = view.welcome
        appliedRev = s.rev
        appliedQueueRev = q.queueRev
        playback.applySession(s, q, isActiveHere, welcome)
        if (welcome) {
            // likes and plays from elsewhere since the library was read, or since this device last asked (rule L1)
            music.followMarks(client.can(ServerCan.Marks), serverNow - System.currentTimeMillis())
            sentVolume = -1.0
            sayVolume()
        }
        changed.value++
        if (welcome && given.isNotEmpty()) goOut()
    }

    private fun onConnection(on: Boolean) {
        if (closed) return
        if (on) {
            apply()
            keepOrSleep()
        } else {
            playback.connectionLost()
            keepOrSleep()
        }
        Log.i(TAG, if (on) "connected as $id" else "connection lost")
        changed.value++
    }

    /** On reconnecting: this device was the active one and still plays (a short network loss). */
    private fun resumeState(): SessionResume? = if (client.isActive) playback.resumeState(session.rev) else null

    private fun onError(code: String, message: String) {
        Log.i(TAG, "error $code: $message")
        // stale and notActive: the session moved on meanwhile, and what it is now is on its way
        if (code == "stale" || code == "notActive" || code == "timeout") return
        music.say(Toast(message, isError = code != "unplayable"))
    }

    // ---------------------------------------------------------------- what this device does: commands

    /** A command that was given. [fields] are asked for when it goes out: what the server can do, and its queue, are known then.
     *  [own]: it is about the player here, which does it by itself when no answer comes soon (called once). [here]: a play that
     *  means this device ([playHere]). */
    private inner class Given(
        val action: String, var own: (() -> Unit)? = null, val refused: () -> Unit = {}, val done: (Long) -> Unit = {}, val here: Boolean = false,
        val fields: () -> JsonObject?,
    ) {
        val number = ++numbers
        val isOwn = own != null
        val isSong = action in Command.SONGS
        val isToPlay = isSong || action == "play"
        val sounded = !playback.elsewhere // it is about what is heard here
        val command = Command(action, session, client.now, serverNow, playback.previousTrackId)
        val presses = playback.presses
        val seeks = playback.seeks
        val entry = playback.entryHere ?: session.current?.key // what is on as it is given: a place is one in that
        val goneOnTo = playback.goneOnTo
        var until = SystemClock.elapsedRealtime() + CONNECT_WAIT_MS // then it waits for a connection no more
        var again = false // it went out already, and got no answer
        var unsure = false // whether it was done is seen in the next welcome
        var heardHere = false // then: something sounded here, and what it asked for was to be heard instead
        var ended = false // the music stopped here by itself since ([musicStopped])

        fun byItself() {
            own?.also { own = null }?.invoke()
        }
    }

    private var numbers = 0
    private val given = ArrayDeque<Given>() // those that wait, in their order: they go out in it
    private val out = mutableListOf<Given>() // those that went out, and have no answer yet
    private val places = mutableListOf<Given>() // seeks that wait for the answer to a command for a song that went out before them; nothing waits for them
    private val flying = mutableListOf<Int>() // of all that went out and has no answer: with which connection
    private var gone = 0 // the connection on which something got no answer: nothing goes out on it any more, though it may still seem to be there
    private var missed: Given? = null // a command for another song that got no answer, and is not given again: the server may have done it
    private var waits: Job? = null

    /** Something was asked for here that the server may not have, or has and has not answered. */
    val isAsking: Boolean get() = given.isNotEmpty() || out.isNotEmpty() || places.isNotEmpty()

    /** Among that is something to play, and no pause was asked for since. */
    val asksToPlay: Boolean get() = (given + out).any { it.isToPlay && !playback.pausedSince(it.presses) }

    /** Among that is a pause that is the last press: it may be behind a song that was asked for before it. */
    val asksToPause: Boolean get() = (given + out).any { it.action == "pause" && it.presses == playback.presses }

    /** Among that is that the music goes to another device: what stops it here is not to stop it there. */
    val handsOver: Boolean get() = (out + given).lastOrNull { it.action == "transfer" }?.let { it.fields()?.get("to") != JsonPrimitive(id) } == true

    /** Connected, and what the player did without a connection has been said: what is asked for here comes after that, since it
     *  is about what this device plays (the next song after this one, not after the one the session still has). */
    private val isReady: Boolean get() = isConnected && appliedWelcome != gone && client.view.value.welcome == appliedWelcome && !playback.tells

    /** A command for the session; a refusal ([refused]) comes back as a toast. All commands go in one line, in the order they
     *  were given: while the connection is down it is tried again at once, and each waits a few seconds for it. [done]: once
     *  the server has done it, with the rev of the session that has it. Without an answer it is sent once more, when the next
     *  connection is there within these seconds and nothing changed since ([decide]), or the user is told. [own]: the player here
     *  does it by itself, and says so when it can: called after the same few seconds without an answer. */
    fun send(
        action: String, fields: JsonObject = JsonObject(emptyMap()), own: (() -> Unit)? = null, refused: () -> Unit = {}, done: (Long) -> Unit = {},
    ) = give(Given(action, own, refused, done) { fields })

    /** A place in the song that is on. [place]: in ms, asked for when it goes out; [own]: it is gone to here, and the server does
     *  not know; [over]: it does, since that rev of the session, or (null) it does not matter any more. */
    fun seek(place: () -> Long, own: (() -> Unit)?, over: (Long?) -> Unit) =
        give(Given("seek", own, { over(null) }, over) { buildJsonObject { put("positionMs", place()) } })

    /** Such a place waits for the answer to a command for a song: what the session says of the place until then is of before. */
    val placeWaits: Boolean get() = places.isNotEmpty()

    /** Play, asked for while the session was this device's as far as it knew (it has said goodbye since): it plays here, also
     *  when another device has the session by then, if that one has it paused. */
    fun playHere(own: () -> Unit, refused: () -> Unit, done: (Long) -> Unit) = give(Given("play", own, refused, done, here = true) { JsonObject(emptyMap()) })

    private fun give(g: Given) {
        if (closed) return
        // (another song is asked for by now: what waits to know which song is there was not meant for that one)
        if (g.isSong) for (p in places + given.filter(::isUnsure)) drop(p)
        given += g
        // (a pause and a place are done here already, and what is left to do is known when the connection is gone)
        if (g.isOwn && g.action == "play") scope.launch {
            delay(CONNECT_WAIT_MS)
            g.byItself()
        }
        goOut()
    }

    /** What is in the line goes out, now or when it can. */
    private fun goOut() {
        if (isReady) return sendGiven()
        if (!isConnected) {
            if (!client.isStarted) client.start()
            client.reconnectNow()
        }
        if (waits?.isActive == true) return
        waits = scope.launch {
            while (given.isNotEmpty() && !closed) {
                if (isReady) {
                    sendGiven()
                } else if (isConnected) {
                    changed.first { isReady || !isConnected }
                    if (!isConnected) client.reconnectNow()
                } else {
                    val now = SystemClock.elapsedRealtime()
                    for (g in given.filter { it.until <= now }) {
                        given -= g
                        failed(g, AWAY)
                    }
                    val left = (given.minOfOrNull { it.until } ?: break) - now
                    withTimeoutOrNull(left) { client.connected.first { it } }
                }
            }
            keepOrSleep() // (it may have been woken for nothing)
        }
    }

    private fun sendGiven() {
        // (a place that waits behind another song was one in the song before it)
        for (g in given.dropWhile { !it.isSong }.filter { it.action == "seek" }) drop(g)
        while (given.isNotEmpty()) {
            val g = given.removeFirst()
            if (isUnsure(g)) {
                places += g
                continue
            }
            val s = session
            val other = s.activeDevice != null && s.activeDevice != id
            // (and so was one that finds the session at another entry by now, whoever went there)
            if (g.action == "seek" && s.current?.key != g.entry && (g.goneOnTo == null || s.current?.trackId != g.goneOnTo)) {
                drop(g)
                continue
            }
            if ((g.sounded || g.here) && g.action in Command.OF_THE_SOUND && other && s.playing) { // it was about the music here, and another device plays by now
                drop(g)
                continue
            }
            out += g
            tell({
                val fields = g.fields()
                when {
                    fields == null -> SessionReply(true, s.rev) // (there is nothing to ask for)
                    g.here && other -> client.command("transfer", buildJsonObject { put("to", id); put("play", true) })
                    else -> client.command(g.action, fields)
                }
            }) { r ->
                out -= g
                if (r.arrived) g.own = null
                if (r.ok) g.done(r.rev) else if (r.arrived) g.refused() else unanswered(g)
                if (g.isSong) sendPlaces(r.arrived)
            }
        }
    }

    /** A place in a song, while a command for a song that was given before it has no answer: that says which song is there. */
    private fun isUnsure(g: Given) = g.action == "seek" && out.any { it.isSong && it.number < g.number }

    /** The answer to a command for a song is there, or ([arrived]: false) will not come: the places that waited for it go out, if
     *  it is still the song they were asked for in ([sendGiven]). */
    private fun sendPlaces(arrived: Boolean) {
        if (out.any { it.isSong }) return // (they wait for that one, too)
        for (p in places.toList()) {
            places -= p
            when {
                !arrived && p.isOwn -> p.byItself() // (it is gone to here, and is told if the session is still at that song)
                given.any { it.isSong && it.number < p.number } -> drop(p) // (that is sent once more, and this was about the song before)
                else -> {
                    p.until = SystemClock.elapsedRealtime() + CONNECT_WAIT_MS
                    line(p)
                }
            }
        }
        if (given.isNotEmpty()) goOut()
    }

    /** Back into the line, at its place. */
    private fun line(g: Given) = given.add(given.indexOfFirst { it.number > g.number }.takeIf { it >= 0 } ?: given.size, g)

    /** The music stopped here by itself (rule T9): a play and a song that were asked for before have ended with it. They are
     *  not given any more. Answers whether one of them went out and has no answer: the server may do it yet, or have done it. */
    fun musicStopped(): Boolean {
        val unsure = missed != null || out.any { it.isToPlay } || given.any { it.unsure && it.isToPlay }
        for (g in given.filter { it.isToPlay }) drop(g)
        for (g in out.filter { it.isToPlay }) {
            g.ended = true
            g.own = null
        }
        missed = null
        return unsure
    }

    /** It is not to be done any more, and nobody has to hear of it. */
    private fun drop(g: Given) {
        given -= g
        places -= g
        g.own = null
        g.refused()
    }

    /** Sends something, and takes what became of it. A welcome is followed ([apply]) once all that went out on the connection
     *  before has come back here: what got no answer is known then. */
    private fun tell(send: suspend () -> SessionReply, then: (SessionReply) -> Unit) {
        val on = client.view.value.welcome
        flying += on
        scope.launch {
            try {
                val r = if (client.view.value.welcome == on) send() else SessionReply(false, 0, "offline")
                if (!r.arrived) gone = on
                then(r)
            } finally {
                flying -= on
                if (client.view.value.welcome != appliedWelcome) apply()
            }
        }
    }

    /** No answer, and the connection is gone: it goes back to its place in the line. But what the player does by itself is said
     *  at the welcome as it is then; only when a song was asked for before it, it has to come after that. */
    private fun unanswered(g: Given) {
        if (closed) return
        if (g.ended) return g.refused()
        val follows = (given + out).any { it.number < g.number && it.isSong }
        if (g.isOwn && (g.action == "seek" || !follows)) return g.byItself()
        if (g.again || g.action == "volume") return failed(g, "服务器没有回应。")
        g.again = true
        g.unsure = true
        g.heardHere = playback.soundsHere // (a phone that is silent does not begin by itself)
        g.until = SystemClock.elapsedRealtime() + CONNECT_WAIT_MS
        line(g)
        goOut()
    }

    /** The session [s] as a new connection's welcome brought it: what became of the commands without an answer. */
    private fun decide(s: PlaybackSession) {
        val late = missed.also { missed = null }
        for (g in listOfNotNull(late) + given.filter { it.unsure }) {
            g.unsure = false
            val became = g.command.became(s, client.serverTimeOf(g.command.pressed), { g.fields() ?: JsonObject(emptyMap()) }, id, g.heardHere && playback.soundsYet, playback.pausedSince(g.presses))
            if (became == Command.Became.Nothing) continue
            if (g.isSong) {
                playback.pauseGivesWay(g.presses)
                playback.placeGivesWay(g.seeks)
            }
            val i = maxOf(0, given.indexOf(g))
            given -= g
            when {
                // it was to be heard here (unless yet another song is asked for by now), and may be already: the song before has ended
                became == Command.Became.Stopped -> when {
                    given.any { it.number > g.number && it.isSong } -> Unit
                    playback.goneOnTo != null && s.current?.trackId == playback.goneOnTo -> playback.goesOn()
                    else -> given.add(i, Given("play") { if (session.playing || session.play != s.play) null else buildJsonObject { put("rev", session.rev) } })
                }
                g === late -> Unit // (the user has been told)
                became == Command.Became.Done -> g.done(s.rev)
                g.isOwn -> g.byItself()
                else -> say("服务器没有回应。")
            }
        }
    }

    /** Commands of that kind that still wait are not given any more. */
    fun withdraw(action: String) {
        for (g in given.filter { it.action == action }) {
            g.own = null
            given -= g
        }
    }

    /** A command at once, for the session as it was at [rev] (null: whatever it is): when somebody changed it since, it is
     *  refused (`stale`). The session that came before the answer has been followed by then. */
    suspend fun ask(action: String, rev: Long?, fields: JsonObjectBuilder.() -> Unit = {}): SessionReply {
        val r = client.command(action, buildJsonObject { fields(); rev?.let { put("rev", it) } })
        if (r.arrived) apply()
        return r
    }

    /** The session was told what the player did by itself: what waited for that goes out. */
    fun tookOver() {
        changed.value++
    }

    /** It was not done, or nobody knows. */
    private fun failed(g: Given, words: String) {
        if (g.isOwn) g.byItself() else say(words)
        if (g.again && g.isSong) {
            missed = g
            g.heardHere = playback.soundsHere
        }
    }

    /** The server cannot be told what was asked for. */
    fun sayAway() = say(AWAY)

    private fun say(words: String) = music.say(Toast(words, isError = true))

    /** Plays a context (rule 3) from [startId], the copy at [startIndex] of [ids]. The server arranges it; a server from
     *  before it could takes albums and folders only as this device shuffled them. */
    fun playContext(context: PlayContext, ids: List<String>, startId: String?, startIndex: Int?, shuffle: Boolean) = give(Given("playContext") {
        val list = SessionModes.window(ids, startId, startIndex, known = { music.lib.track(it) != null })
        val was = SessionModes.parse(session.mode)
        val order = if (shuffle && !PlayQueue.shuffled(was)) PlaybackOrder.ShuffleTracks else was
        var start = startId
        var arranged: List<String>? = null
        if (PlayQueue.grouped(order) && !can(ServerCan.Arrange)) {
            val q = PlayQueue({ music.lib.track(it) }).also { it.order = order }
            start = q.start(context, list.ids, startId, shuffle) ?: startId
            arranged = q.contextIds
        }
        if (list.ids.isEmpty()) null
        else buildJsonObject {
            putJsonObject("context") { put("kind", context.kind); put("id", context.id); put("label", context.label) }
            put("ids", JsonArray(list.ids.map(::JsonPrimitive)))
            start?.let { put("startId", it) }
            if (list.startIndex != null && can(ServerCan.StartIndex)) put("startIndex", list.startIndex)
            if (shuffle) put("shuffle", true)
            arranged?.let { put("order", JsonArray(it.map(::JsonPrimitive))) }
        }
    })

    fun setMode(order: PlaybackOrder) = give(Given("mode") {
        var arranged: List<String>? = null
        if (PlayQueue.grouped(order) && !can(ServerCan.Arrange)) {
            val q = PlayQueue({ music.lib.track(it) })
            val s = session
            q.mirror(null, queue.order, queue.pointer, queue.manual.map { it.key to it.trackId }, s.current?.trackId, s.current?.key, SessionModes.parse(s.mode), s.stopAfterCurrent)
            q.changeOrder(order)
            arranged = q.contextIds
        }
        buildJsonObject { put("mode", SessionModes.of(order)); arranged?.let { put("order", JsonArray(it.map(::JsonPrimitive))) } }
    })

    /** Moves playback to that device (rule 4); the one it leaves stops. Playing as before unless said. */
    fun transfer(deviceId: String, play: Boolean? = null) =
        send("transfer", buildJsonObject { put("to", deviceId); play?.let { put("play", it) } })

    /** Any device's volume (rule 8): this one's here (the system's media volume), another's through the server. */
    fun setVolume(deviceId: String, volume: Double?, muted: Boolean? = null) {
        if (deviceId == id) {
            muted?.let(::setMutedHere)
            volume?.let(::setVolumeHere)
            return
        }
        send("volume", buildJsonObject { put("device", deviceId); volume?.let { put("volume", it) }; muted?.let { put("muted", it) } })
    }

    // ---------------------------------------------------------------- what this device's player does: reports

    /** A report about the entry [key] (the active device only), with how long was [heard] of its play. Without a connection
     *  nothing is said: when it is back, the player says how it stands (LocalPlayback). It is said of the session the player
     *  has followed: one that came since, and that it has not, makes it out of date. [answered]: with whether it was so, and
     *  that one has been followed by now. Answers whether it was said. */
    fun report(
        event: String, key: String, positionSeconds: Double, durationSeconds: Double? = null, now: SessionNow? = null, heard: SessionHeard? = null,
        answered: (reply: SessionReply, late: Boolean) -> Unit = { _, _ -> },
    ): Boolean {
        if (closed || !isActiveHere || !isConnected) return false
        val ms = (maxOf(0.0, positionSeconds) * 1000).toLong()
        val durationMs = durationSeconds?.takeIf { it > 0 }?.let { (it * 1000).toLong() }
        val rev = appliedRev
        tell({ client.report(event, key, ms, rev, durationMs, now, heard) }) { r ->
            if (r.code == "stale") apply() // (the session that made it so came before the answer)
            answered(r, r.code == "stale" && appliedRev > rev)
        }
        return true
    }

    /** How long was heard of a play of the session, and nothing else (from any device: the one playback just left, too). */
    fun report(heard: SessionHeard, taken: () -> Unit) {
        if (closed || !isConnected) return
        scope.launch { if (client.report(heard).arrived) taken() }
    }

    // ---------------------------------------------------------------- this device's volume: the system's media volume

    val volumeHere: Double
        get() = audio.getStreamVolume(AudioManager.STREAM_MUSIC).toDouble() / maxOf(1, audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC))

    val mutedHere: Boolean get() = audio.isStreamMute(AudioManager.STREAM_MUSIC)

    private fun setVolumeHere(v: Double) {
        val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
        audio.setStreamVolume(AudioManager.STREAM_MUSIC, (v.coerceIn(0.0, 1.0) * max).roundToInt(), 0)
        if (v > 0 && mutedHere) setMutedHere(false)
        sayVolume()
    }

    private fun setMutedHere(m: Boolean) {
        audio.adjustStreamVolume(AudioManager.STREAM_MUSIC, if (m) AudioManager.ADJUST_MUTE else AudioManager.ADJUST_UNMUTE, 0)
        sayVolume()
    }

    /** This device's volume, for the others' lists (on every change). */
    private fun sayVolume() {
        if (closed || !isConnected) return
        val v = Math.round(volumeHere * 1000) / 1000.0
        val m = mutedHere
        if (v == sentVolume && m == sentMuted) return
        sentVolume = v
        sentMuted = m
        scope.launch { client.device(v, m) }
        changed.value++
    }

    private companion object {
        const val CONNECT_WAIT_MS = 3_000L // a command waits so long for a connection, and for the player here to do it by itself
        const val AWAY = "正在重新连接服务器，稍后再试。"
        const val TAG = "Sonus"
    }
}
