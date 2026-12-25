package com.creeperux.sonus.playback

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioManager
import android.media.audiofx.LoudnessEnhancer
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import androidx.annotation.OptIn
import androidx.core.net.toUri
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.HttpDataSource
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlaybackException
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.RenderersFactory
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.source.UnrecognizedInputFormatException
import com.creeperux.sonus.core.AudioQuality
import com.creeperux.sonus.core.AutoQuality
import com.creeperux.sonus.core.Heard
import com.creeperux.sonus.core.LoudnessLevel
import com.creeperux.sonus.core.LoudnessMode
import com.creeperux.sonus.core.PlayContext
import com.creeperux.sonus.core.PlayQueue
import com.creeperux.sonus.core.PlaybackOrder
import com.creeperux.sonus.core.QualityBadgeInfo
import com.creeperux.sonus.core.QualityPolicy
import com.creeperux.sonus.core.QueueEntry
import com.creeperux.sonus.core.QueueMove
import com.creeperux.sonus.core.RemoteQueue
import com.creeperux.sonus.core.ReplayGainMode
import com.creeperux.sonus.core.Scrobbling
import com.creeperux.sonus.core.ServerUnreachableException
import com.creeperux.sonus.core.SongRenditions
import com.creeperux.sonus.core.StreamHeaderInfo
import com.creeperux.sonus.core.SubsonicException
import com.creeperux.sonus.core.Track
import com.creeperux.sonus.core.connect.Follow
import com.creeperux.sonus.core.connect.OwnWords
import com.creeperux.sonus.core.connect.PlaybackSession
import com.creeperux.sonus.core.connect.PlayerNow
import com.creeperux.sonus.core.connect.ServerCan
import com.creeperux.sonus.core.connect.SessionModes
import com.creeperux.sonus.core.connect.SessionNow
import com.creeperux.sonus.core.connect.SessionQueue
import com.creeperux.sonus.core.connect.SessionResume
import com.creeperux.sonus.data.Settings
import com.creeperux.sonus.session.MusicSession
import com.creeperux.sonus.session.SessionLink
import com.creeperux.sonus.session.Toast
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.abs
import kotlin.math.log10
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt

/**
 * This device's own player (the playing half of the Windows app's MusicService): the queue ([PlayQueue]) decides what
 * plays; Media3's ExoPlayer holds just the current song and the one after it, loaded early so one runs into the next
 * without a gap. When ExoPlayer moves on by itself, the queue moves with it. "Now playing" is said once a song really
 * starts; a play counts when half the song, or four minutes, was really heard ([Heard]). Saves the queue on the
 * server (savePlayQueue) so another device, or this one next time, can continue. Lives on the main thread.
 *
 * With Sonus Connect version 2 ([link], on a server that offers it) the queue and what plays are the user's session on
 * the server: the actions below become its commands, the queue shows the session's, and the player plays only while
 * this device is the session's active device, following the session and reporting what really happens (the Windows
 * app's MusicService does the same). While another device plays, this one shows that device's song and position, and
 * the system's media controls (QueuePlayer) steer it.
 */
@OptIn(UnstableApi::class)
class LocalPlayback(
    private val context: Context,
    private val settings: Settings,
    private val http: OkHttpClient,
    private val scope: CoroutineScope,
    private val renderers: RenderersFactory? = null, // the tests' own sound output
) : Playback {
    private var session: MusicSession? = null
    private var queue = newQueue()
    private val stateFlow = MutableStateFlow(PlayerState(order = settings.order))
    private val positionFlow = MutableStateFlow(0.0)
    private val linkFlow = MutableStateFlow<SessionLink?>(null)
    private var heard = newHeard() // how long the songs really sounded here
    private var nowPlayingSent = false
    private var savedAt = 0L
    private var ticker: Job? = null
    private var saveJob: Job? = null
    private var failures = 0 // songs in a row that could not play (without a session: skipped, up to five)
    private var ticket = 0 // up with every load, and when the player is given up: what was asked for the song before is late
    private var lost = false // the error on show is the server's or the sound output's, not the song's (rule T9)
    private var rested = false // since the error the session was seen paused, or the user pressed play (PlayerNow.rested)
    private var triedAgain: Pair<String, Double>? = null // the song and the place that were tried once more after a network error
    private var stallAskedAt = 0L // when the server was last asked whether it is there, the player waiting for data
    private val noPreload = mutableSetOf<String>() // songs whose early load failed: loaded only when they come up
    private var seekOut = false // the session is being told of a place that was gone to here
    private var playingOut = 0 // and that it plays (on, after a wait), and where: the number of that word (0: none is on its way)
    private var playings = 0 // such words so far
    private val ahead get() = seekOut || playingOut != 0 // until it has both, where it thinks the player is is of before
    private var strayed: Strayed? = null // the player went to a place asked for here, and no session that knows of it has been followed yet
    private var positionHeldUntil = 0L // a seek sent for another device: the session's position is not shown until it says so

    /** Play or pause, asked for on this device: by the user, or by the system (headphones pulled out). It stands until the session
     *  has it: one that was on its way meanwhile, or that answers something said before, or the first one after a loss, knows
     *  nothing of it, and that it plays, or not, is not followed. */
    private class Wish(val play: Boolean) {
        var told = false // the server is being told
        var rev = Long.MAX_VALUE // the session that has it
        var held = false // a session asked for the opposite meanwhile
    }

    /** The player went by itself to the place that was asked for here, [said] to the session. */
    private class Strayed(val said: Follow.Said) {
        var from = Long.MAX_VALUE // the sessions from this rev on know of it, or of what came instead of it
        var refused = false // it never came to the session, or was not taken: its place is wrong until the player is where a session is
    }

    /** What was done here without the session is being made the session's, which was [first] then ([tell]). */
    private class Telling(first: PlaybackSession) {
        private val play = first.play
        private val places = mutableSetOf(first.positionMs)
        var asksToPlay = false // that is on its way
        var ended = false // and the music stopped here by itself since
        var moved = false // somebody else went to another place in the song meanwhile, or began it again: that stands
            private set

        /** The session gets this place from here. */
        fun says(positionMs: Long) {
            places += positionMs
        }

        /** A session came, at the entry that is on here, after the one [before]. */
        fun sees(s: PlaybackSession, before: PlaybackSession?, serverNow: Long) {
            if (s.play != play || (s.positionMs !in places && Follow.jumped(before, s, serverNow))) moved = true
        }
    }

    private data class CachedRenditions(val data: SongRenditions, val fetchedAtMs: Long)

    private val mainHandler = Handler(Looper.getMainLooper())
    private val renditionsCache = ConcurrentHashMap<String, CachedRenditions>()
    private val renditionsLoading = mutableSetOf<String>()
    private val streamHeaders = ConcurrentHashMap<String, StreamHeaderInfo>()
    private val streamEtags = newStreamEtagStore()
    private val requestedTiers = ConcurrentHashMap<String, String>()
    private var transcodeOffsetSec: Double = 0.0
    private var pendingMidStartTrackId: String? = null
    private var pendingMidStartAtSec: Double = 0.0
    private var libraryWatcherJob: Job? = null
    @Volatile private var meteredNetwork = false
    private val auto = AutoQuality()
    private var bufferingSinceMs = 0L
    private var loudnessEnhancer: LoudnessEnhancer? = null
    private var enhancerSessionId: Int = C.AUDIO_SESSION_ID_UNSET
    private var networkCallbackRegistered = false

    // Sonus Connect version 2: the session as last applied, and what the player has of it
    private var remote: PlaybackSession? = null
    private var engineKey: String? = null // the session entry the player has loaded
    var goneOnTo: String? = null // the song the player went on to by itself (gapless), until the session follows
        private set
    private var overPlay: Long? = null // the session's play that is over here (PlayerNow.overPlay)
    private var overAt = 0.0 // where that song ended, in seconds
    private var ending: Pair<String, Long>? = null // of this entry, in this play, `ended` is on its way: said twice it would end the next play, too (repeat one)
    private var fetching = false // the session's song is not in this library yet: it is being read
    private val asked = mutableSetOf<String>() // songs of the session this library lacks, asked for once
    private var toldRev = 0L // the session as it was when it was told of the error on show (`paused` for a lost server, `failed`)
    private val ownWords = OwnWords()
    private var wish: Wish? = null // the last play or pause made here, until the session has it
    private var lastPlay = false // which of them it was
    private var alone = false // play was pressed here and the session could not be told: this device plays by itself until it can
    private var sought = false // the player went to a place asked for here, and the session could not be told
    private var telling: Telling? = null // it can be told now, and is
    private var sounds = false // the player's isPlaying as it said last
    private var changing = false // the player is being given another song: what it reports meanwhile is nothing it does by itself
    private var loadedSaid = false // `loaded` was reported for engineKey
    private var saidAt = 0L
    private var sayPositionAt = 0L

    override val state: StateFlow<PlayerState> = stateFlow.asStateFlow()
    override val position: StateFlow<Double> = positionFlow.asStateFlow()
    override val queueEntries: List<QueueEntry> get() = queue.entries
    override val nextTrackId: String? get() = queue.peekNext() ?: if (linkFlow.value != null) remote?.next else null
    override val previousTrackId: String? get() = queue.peekPrevious()
    override val canSkipNext: Boolean get() = queue.hasNext() || (linkFlow.value != null && remote?.next != null)
    override val canSkipPrevious: Boolean get() = queue.hasPrevious()
    override fun placeIn(ids: List<String>): Int? = queue.placeIn(ids)

    /** Sonus Connect version 2, when the server offers it. */
    val link: StateFlow<SessionLink?> = linkFlow.asStateFlow()

    var replayGain: ReplayGainMode = settings.replayGain
        set(v) {
            field = v
            settings.replayGain = v
            applyVolume(current)
        }

    var wifiQuality: AudioQuality = settings.wifiQuality
        set(v) {
            if (field == v) return
            field = v
            settings.wifiQuality = v
            auto.reset()
            refreshPreload()
        }

    var cellularQuality: AudioQuality = settings.cellularQuality
        set(v) {
            if (field == v) return
            field = v
            settings.cellularQuality = v
            auto.reset()
            refreshPreload()
        }

    var loudnessLevel: LoudnessLevel = settings.loudnessLevel
        set(v) {
            if (field == v) return
            field = v
            settings.loudnessLevel = v
            applyVolume(current)
        }

    var loudnessMode: LoudnessMode = settings.loudnessMode
        set(v) {
            if (field == v) return
            field = v
            settings.loudnessMode = v
            applyVolume(current)
        }

    var alwaysOriginal: Boolean = settings.alwaysOriginal
        set(v) {
            if (field == v) return
            field = v
            settings.alwaysOriginal = v
            auto.reset()
            refreshPreload()
        }

    private val activeNetworkQuality: AudioQuality get() = if (meteredNetwork) cellularQuality else wifiQuality

    /** OkHttp derivative for ExoPlayer that captures X-Sonus-* rendition headers and guards Range requests with If-Range ETag. */
    private val streamHttp: OkHttpClient by lazy {
        http.mediaClient(
            StreamIfRangeInterceptor(
                streamEtags = streamEtags,
                shouldGuard = { session?.client?.supportsRenditions == true },
                onStreamHeaders = { songId, info ->
                    streamHeaders[songId] = info
                    mainHandler.post { if (current?.id == songId) updateBadge(current) }
                },
            ),
        )
    }

    val current: Track? get() = session?.lib?.track(queue.current)

    /** With a session, another device plays it (or none does): this one shows it and its player is silent. */
    val elsewhere: Boolean get() = linkFlow.value?.isActiveHere == false && !alone

    /** It plays, and the session does not know. */
    val playsAlone: Boolean get() = alone && state.value.isActive

    /** Something sounds here, or will as soon as it has the song. */
    val soundsHere: Boolean get() = !elsewhere && soundsYet

    /** The same, whoever has the session by now: this device has not followed that yet. */
    val soundsYet: Boolean get() = playsHere && (fetching || (exo.mediaItemCount > 0 && exo.playbackState != Player.STATE_ENDED))

    /** The session's entry that is on here; null while another device has it, or nothing is loaded. */
    val entryHere: String? get() = engineKey.takeIf { !elsewhere }

    /** The session is being told what was done here: a command that is given now is about what that makes of it, and comes after. */
    val tells: Boolean get() = telling != null

    /** Goes up with each play and pause asked for here: the last one counts. */
    var presses = 0
        private set

    /** How often a place was asked for here. */
    var seeks = 0
        private set

    /** Pause was asked for here since there were so many [presses], and no play after it. */
    fun pausedSince(presses: Int): Boolean = this.presses != presses && !lastPlay

    /** Play sounds here when the server cannot be told: no other device has the session, as far as this one knows. */
    private val mayPlayHere: Boolean get() = !elsewhere || linkFlow.value?.session?.activeDevice == null

    /** The session as another device plays it (for the system's media controls), or null. */
    val remoteSession: PlaybackSession? get() = remote?.takeIf { elsewhere && it.current != null && it.activeDevice != null }

    /** The clock of the waits and pauses here, in ms: it goes on in deep sleep, and is not set back as the time of day can be. */
    private fun now(): Long = SystemClock.elapsedRealtime()

    private fun newHeard() = Heard(clock = SystemClock::elapsedRealtime)

    private fun newQueue() = PlayQueue({ session?.lib?.track(it) }).also { q ->
        q.order = settings.order
        q.onChanged = {
            stateFlow.update { it.copy(queueVersion = it.queueVersion + 1, order = q.order, context = q.playContext, stopAfterCurrent = q.stopAfterCurrent) }
            refreshPreload()
            scheduleSave()
        }
    }

    /** The player: made on first use, on the main thread, and kept for the life of the app. */
    val exo: ExoPlayer by lazy {
        ensureNetworkObserver()
        (if (renderers != null) ExoPlayer.Builder(context, renderers) else ExoPlayer.Builder(context))
            .setMediaSourceFactory(
                DefaultMediaSourceFactory(OkHttpDataSource.Factory(streamHttp))
                    .setLoadErrorHandlingPolicy(StreamLoadErrorHandlingPolicy()),
            )
            .setAudioAttributes(AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MUSIC).build(), true)
            .setHandleAudioBecomingNoisy(true)
            .setWakeMode(C.WAKE_MODE_NETWORK)
            .build()
            .also { it.addListener(listener) }
    }

    private fun ensureNetworkObserver() {
        if (networkCallbackRegistered) return
        networkCallbackRegistered = true
        meteredNetwork = detectMeteredNetwork()
        runCatching {
            val cm = context.getSystemService(ConnectivityManager::class.java) ?: return
            cm.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                    val metered = caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) ||
                        !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                    if (metered != meteredNetwork) {
                        meteredNetwork = metered
                        mainHandler.post {
                            auto.reset()
                            Log.i(TAG, "network changed -> ${if (metered) "metered/cellular" else "wifi/unmetered"} (next track)")
                            refreshPreload()
                        }
                    }
                }
            })
        }
    }

    private fun detectMeteredNetwork(): Boolean = runCatching {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
        caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) || !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
    }.getOrDefault(false)

    /** What the system's media controls (notification, lock screen, headphones, car) talk to: the player, with next and
     *  previous going through the queue, or another device's playback while that one plays the session. */
    val sessionPlayer: QueuePlayer by lazy { QueuePlayer(exo, this) }

    /** Signed in (a session) or out (null): what plays stops. */
    fun attach(s: MusicSession?) {
        if (session === s) return
        if (session != null) {
            listen()
            countHere(heard.leave())
            saveNow()
            stop()
            exo.clearMediaItems()
        }
        heard = newHeard()
        ticket++
        libraryWatcherJob?.cancel()
        libraryWatcherJob = null
        session = s
        linkFlow.value = null
        remote = null
        engineKey = null
        goneOnTo = null
        overPlay = null
        fetching = false
        ending = null
        ownWords.forget()
        wish = null
        alone = false
        sought = false
        telling = null
        nothingOut()
        strayed = null
        asked.clear()
        lost = false
        renditionsCache.clear()
        renditionsLoading.clear()
        streamHeaders.clear()
        streamEtags.clear()
        requestedTiers.clear()
        transcodeOffsetSec = 0.0
        pendingMidStartTrackId = null
        pendingMidStartAtSec = 0.0
        auto.reset()
        queue = newQueue()
        stateFlow.value = PlayerState(order = queue.order)
        sessionPlayer.refresh()
        if (s != null) {
            libraryWatcherJob = scope.launch {
                s.libraryState.drop(1).collect {
                    // Only what the server said about renditions goes stale with the library. The If-Range ETags stay:
                    // they are what keeps a Range request on the playing song from splicing a new representation onto
                    // the old one (a refresh after a rescan must not reopen that, review 4 §1.1).
                    renditionsCache.clear()
                }
            }
        }
    }

    /** Sonus Connect version 2 for this sign-in (null: none). */
    fun attachLink(l: SessionLink?) {
        linkFlow.value = l
        stateFlow.update { it.copy(queueVersion = it.queueVersion + 1) }
    }

    /** A command for the session (true: done that way). Without a connection the active device does what its player can
     *  do by itself ([playerOffline]: pause, play, seek; the session is told later: [applySession]); anything else waits a
     *  moment for the connection, and so does all of it while the link sleeps: it said goodbye, and nothing plays here.
     *  [own]: what the player does by itself when no answer comes soon. */
    private fun command(
        action: String, fields: JsonObject = JsonObject(emptyMap()), playerOffline: Boolean = false,
        own: (() -> Unit)? = null, refused: () -> Unit = {}, done: (Long) -> Unit = {},
    ): Boolean {
        val l = linkFlow.value ?: return false
        if (!l.isConnected && playerOffline && !elsewhere && l.isAwake) return false
        l.send(action, fields, own, refused, done)
        return true
    }

    /** Play or pause was asked for here. Null: it is another device's playback. */
    private fun wished(play: Boolean): Wish? {
        presses++
        lastPlay = play
        wish = if (linkFlow.value != null && mayPlayHere) Wish(play) else null
        return wish
    }

    /** What the session asks for, playing or not: so it is done, but for something else that was asked for here and that it does
     *  not know of yet. */
    private fun allowed(play: Boolean): Boolean {
        val w = wish?.takeIf { it.play != play } ?: return true
        w.held = true
        return false
    }

    /** The wish [w] has been answered: the session [rev] has it, or (null) it was refused, and what the session says stands. */
    private fun answered(w: Wish?, rev: Long?) {
        if (w == null || wish !== w) return
        w.rev = minOf(w.rev, rev ?: 0)
        val s = remote ?: return
        if (s.rev < w.rev) return // (it is on its way)
        forget()
        if (wish != null || !w.held || elsewhere || telling != null) return
        followHere(s, s, ownWords.isOwn(s))
        if (!w.play) sayState() // (the session's clock went on meanwhile, and a player that did not sound says nothing by itself)
    }

    /** The session is as it was asked for: from now on it is followed. Not yet when that was the song before, and the pause is
     *  still to come behind another one: that would begin to sound until the pause is there. */
    private fun forget() {
        if (linkFlow.value?.asksToPause != true) wish = null
        else wish?.let {
            it.told = true
            it.rev = Long.MAX_VALUE
        }
    }

    /** The wish [w] did not get to the server, as far as is known: it is told when it can be. */
    private fun untold(w: Wish?) {
        w?.told = false
    }

    /** The place that was asked for here did not, either. */
    private fun soughtHere() {
        sought = linkFlow.value != null && !elsewhere
    }

    /** The session has it, or will not have it. */
    private fun placed() {
        seekOut = false
        sought = false
    }

    /** Nothing of where the player is is on its way to the session, or it does not matter any more. */
    private fun nothingOut() {
        seekOut = false
        playingOut = 0
    }

    /** The place that was asked for here as the [seek]-th is in the session since [rev], or (null) never will be. When the session is
     *  elsewhere all the same, something was asked for after that (the song from its start, say), and it may look as before both:
     *  a session is not seen here when the next one comes at once. */
    private fun placed(rev: Long?, seek: Int) {
        if (seek != seeks) return // (a newer one is on its way)
        placed()
        val stray = strayed ?: return
        val s = remote ?: return
        stray.refused = rev == null
        stray.from = rev ?: (s.rev + 1)
        if (rev == null || s.rev < rev || elsewhere || telling != null || alone || s.current?.key != engineKey) return
        followHere(s, s, ownWords.isOwn(s))
    }

    /** Another song was asked for here after so many [presses], and the session went to it: a pause from before is over. */
    fun pauseGivesWay(presses: Int) {
        if (this.presses == presses && wish?.play == false) wish = null
    }

    /** The same for a place, after so many [seeks]: it was one in the song before, or in this one before it began again. */
    fun placeGivesWay(seeks: Int) {
        if (this.seeks == seeks) placed()
    }

    /** The song that was asked for sounds here already, since the player went on to it by itself; the session was at it, and
     *  stopped: it is to hear where this is ([tell]). */
    fun goesOn() {
        alone = true
    }

    /** The session is at the entry [key] now, whose song the player went on to by itself. */
    private fun arrivedAt(key: String) {
        engineKey = key
        goneOnTo = null
        overPlay = null
        loadedSaid = false
        strayed = null
    }

    /** The song that is on here: the queue's, or the one the player went on to by itself before the session knew. */
    private val songHere: String? get() = goneOnTo ?: queue.current

    // ---------------------------------------------------------------- playing

    override fun play(context: PlayContext, ids: List<String>, startId: String?, shuffle: Boolean, startIndex: Int?) {
        linkFlow.value?.let { l ->
            l.playContext(context, ids, startId, startIndex, shuffle)
            return
        }
        val start = queue.start(context, ids, startId, shuffle, startIndex) ?: return
        settings.order = queue.order
        failures = 0
        ensureRenditions(*(listOf(start) + queue.entries.take(19).map { it.trackId }).toTypedArray())
        load(start, autoplay = true)
    }

    override fun togglePlay() {
        if (session == null) return
        if (queue.current != null && state.value.isActive) pause() else resume()
    }

    /** Play with nothing loaded (rule P6): the songs queued by hand, else the liked ones, else the whole library. */
    private fun playSomething() {
        val s = session ?: return
        if (queue.entries.any { it.manual }) {
            if (command("play")) return // (the session does the same)
            failures = 0
            queue.next()?.let { load(it, autoplay = true) }
            return
        }
        val (ctx, ids) = s.contextOf("playlist", if ((s.playlist("liked")?.entries?.size ?: 0) > 0) "liked" else "library")
        play(ctx, ids)
    }

    override fun resume() {
        if (songHere == null) {
            playSomething()
            return
        }
        if (state.value.status == PlayerStatus.Error) {
            rested = true
            triedAgain = null
        }
        // through the session, a song that failed here too: it plays there before anything sounds here. Only when the server
        // cannot be told the active device plays by itself, and the session hears of it when it can (applySession)
        val s = remote
        val cur = s?.current
        fun byItself() {
            alone = linkFlow.value != null
            // (the player let go of a session that was found to be nobody's: it takes the song up again, and the play of it)
            val again = remote?.takeIf { alone && engineKey == null && it.current?.trackId == songHere }
            again?.current?.let {
                engineKey = it.key
                if (serverCounts) countHere(heard.follow(it.trackId, again.play))
            }
            playHere()
        }
        val l = linkFlow.value
        val here = mayPlayHere
        // (nobody's as far as is known, and there is no connection: somebody may have had it since, and paused it)
        val unsure = here && l != null && !l.isConnected && (elsewhere || !l.isAwake)
        // (nobody's: should the answer get lost, this is what it was)
        if (here && elsewhere && cur != null) ownWords.say(Follow.Said(cur.key, true, s.positionMs))
        val w = wished(true)?.also { it.told = true }
        l?.withdraw("pause") // (one that waits behind a song that was asked for: this is the last word)
        val press = presses
        val key = engineKey
        if (w != null && l?.isConnected == true && s != null && key != null && cur?.key == key) when {
            // a pause that the session does not know of yet is taken back: it plays, as far as the session knows
            s.playing -> if (state.value.status != PlayerStatus.Error) followHere(s, s, own = true)
            // (the answer may get lost: this is what it was)
            abs(currentPositionSec() * 1000 - s.positionMs) < 1_000 -> ownWords.say(Follow.Said(key, true, s.positionMs))
        }
        val own: () -> Unit = {
            untold(w)
            if (press == presses) { // (else it was paused again meanwhile)
                if (!mayPlayHere) l?.takeIf { !it.isConnected }?.sayAway() else if (!state.value.isActive) byItself()
            }
        }
        if (unsure) {
            l?.playHere(own, refused = { answered(w, null) }) { answered(w, it) }
        } else if (!command("play", playerOffline = true, own = own.takeIf { here }, refused = { answered(w, null) }) { answered(w, it) }) {
            untold(w)
            byItself()
        }
    }

    /** The song that is on plays (again), without asking anybody. */
    private fun playHere() {
        val id = songHere ?: return
        val status = state.value.status
        val failed = status == PlayerStatus.Error
        failures = 0
        when {
            failed || status == PlayerStatus.Stopped || currentPlayerId() != id -> load(id, autoplay = true, at = position.value, samePlay = failed)
            exo.playbackState == Player.STATE_ENDED -> load(id, autoplay = true) // from its start again
            else -> {
                // loading first: play() may report playing at once (from its own call), which must not be overwritten
                if (!exo.isPlaying) setStatus(PlayerStatus.Loading)
                if (exo.playbackState == Player.STATE_IDLE) exo.prepare()
                startSound()
                startTicker()
            }
        }
    }

    /** The player plays as soon as it has the data. The sound may be refused (somebody is on the phone): paused, then. */
    private fun startSound() {
        exo.play()
        if (!exo.playWhenReady) soundTaken()
    }

    /** The system took the sound away before the song could be heard (headphones pulled out, a call, another app): paused, and
     *  the session hears it, or its next change would start the music, on the phone's speaker perhaps. */
    private fun soundTaken() {
        if (elsewhere || state.value.status == PlayerStatus.Error) return
        pausedByTheSystem()
        setStatus(PlayerStatus.Paused)
        scheduleSave(soon = true)
        sayHere("paused")
    }

    /** Headphones pulled out, the sound taken for good: a pause like one that is pressed. (When nothing else was asked for, the
     *  player's `paused` says it. When the music was just given to another device it is about the sound here alone.) */
    private fun pausedByTheSystem() {
        val w = held() ?: return
        if (linkFlow.value?.run { isAsking && !handsOver } == true) sendPause(w)
    }

    /** Headphones pulled out while what is to play here waits for its answer, or for the song to be read: ExoPlayer does not play
     *  yet, and says nothing when it was the headphones that paused it before. */
    private val unplugged = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (exo.playWhenReady) return
            if (soundsHere) soundTaken() else if (mayPlayHere && linkFlow.value?.asksToPlay == true) pausedByTheSystem()
        }
    }

    init {
        context.registerReceiver(unplugged, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
    }

    /** Pause is the last word: a play that waits is not given any more. */
    private fun held(): Wish? {
        linkFlow.value?.withdraw("play")
        return wished(false)
    }

    /** The pause [w] goes out, after what else was asked for and waits (an album to play, say): it holds that, too. */
    private fun sendPause(w: Wish?) {
        w?.told = true
        val own = { untold(w) }.takeIf { mayPlayHere }
        val offline = linkFlow.value?.isAsking != true
        if (!command("pause", playerOffline = offline, own = own, refused = { answered(w, null) }) { answered(w, it) }) untold(w)
    }

    override fun pause() {
        val here = !elsewhere
        val w = held()
        // the player that sounds here stops at once, whatever becomes of the command
        if (here) {
            val waits = state.value.isActive && !fetching && !exo.isPlaying && exo.playbackState != Player.STATE_ENDED
            exo.pause()
            if (state.value.isActive) setStatus(PlayerStatus.Paused)
            scheduleSave(soon = true)
            // (one that sounds has said so by now; for one that still loads, or waits for data, the session's clock has run on,
            // and the player would go there: over what nobody has heard)
            if (waits) sayHere("paused")
        }
        sendPause(w)
    }

    override fun next() {
        if (command("next")) return
        failures = 0
        val id = queue.next()
        if (id != null) load(id, autoplay = true) else stop()
    }

    override fun previous() {
        if (command("previous")) return // the server goes back to the start more than 3 s in, as below
        if (position.value > 3) {
            seek(0.0)
            return
        }
        failures = 0
        val id = queue.previous()
        if (id != null) load(id, autoplay = true) else seek(0.0)
    }

    override fun previousTrack() {
        if (command("previous", buildJsonObject { put("force", true) })) return
        failures = 0
        val id = queue.previous()
        if (id != null) load(id, autoplay = true) else seek(0.0)
    }

    fun stop() {
        exo.stop()
        transcodeOffsetSec = 0.0
        pendingMidStartTrackId = null
        pendingMidStartAtSec = 0.0
        positionFlow.value = 0.0
        stateFlow.update { it.copy(status = PlayerStatus.Stopped, error = null, qualityBadge = null, qualityIsLossless = false) }
        ticker?.cancel()
    }

    private fun currentPositionSec(): Double = transcodeOffsetSec + exo.currentPosition / 1000.0

    private fun isLiveTranscodeUnseekable(trackId: String?): Boolean {
        val id = trackId ?: return false
        val h = streamHeaders[id] ?: return false
        if (h.quality != "transcode") return false
        return !exo.isCurrentMediaItemSeekable || transcodeOffsetSec > 0.0
    }

    private fun isRequestedTierReady(t: Track): Boolean {
        val s = session ?: return false
        if (!s.client.supportsRenditions) return false
        val tier = requestedTiers[t.id] ?: return false
        if (tier == "original") return true
        val rend = renditionsCache[t.id]?.data ?: return false
        val srcFmt = rend.sourceFormat.ifEmpty { t.suffix }.trim().lowercase()
        val isUnplayableLossy = srcFmt == "wma" || srcFmt == "mpc"
        if (!rend.sourceLossless && !isUnplayableLossy && (tier == "lossless" || tier == "veryHigh")) return true
        val lookupTier = if (isUnplayableLossy && (tier == "lossless" || tier == "veryHigh")) "high" else tier
        return rend.renditions.any { it.tier.equals(lookupTier, ignoreCase = true) }
    }

    private fun seekLiveTranscode(trackId: String, targetSec: Double, autoplay: Boolean) {
        val t = session?.lib?.track(trackId)
        if (t != null && isRequestedTierReady(t)) {
            // Rendition is now ready: reload cleanly without timeOffset so ExoPlayer seeks via Range.
            load(trackId, autoplay = autoplay, at = targetSec, useTimeOffset = false, samePlay = true)
            return
        }
        refreshRenditionNow(trackId)
        load(trackId, autoplay = autoplay, at = targetSec, useTimeOffset = targetSec >= 1.0, samePlay = true)
    }

    private fun refreshRenditionNow(trackId: String) {
        val s = session ?: return
        if (!s.client.supportsRenditions || trackId.isEmpty() || !renditionsLoading.add(trackId)) return
        scope.launch {
            try {
                val found = s.client.getSonusRenditions(listOf(trackId))
                val now = now()
                mainHandler.post {
                    renditionsLoading.remove(trackId)
                    found[trackId]?.let { info ->
                        renditionsCache[trackId] = CachedRenditions(info, now)
                        if (current?.id == trackId) {
                            applyVolume(current)
                            updateBadge(current)
                        }
                    }
                }
            } catch (e: Exception) {
                mainHandler.post { renditionsLoading.remove(trackId) }
                Log.i(TAG, "refreshRenditionNow: ${e.message}")
            }
        }
    }

    override fun seek(seconds: Double) {
        val d = state.value.duration
        val at = seconds.coerceIn(0.0, if (d > 0) d else seconds.coerceAtLeast(0.0))
        val here = !elsewhere
        val key = engineKey
        val asked = now()
        seeks++
        // (it may have waited, for the answer to a song before it say: the place the player has come to since)
        fun place(): Long {
            if (!here || now() - asked < 500 || engineKey != key || goneOnTo != null) return (at * 1000).toLong()
            return (placeHere * 1000).toLong().also { ms -> key?.let { ownWords.say(Follow.Said(it, null, ms)) } }
        }
        val l = linkFlow.value
        if (l != null && (l.isConnected || elsewhere || !l.isAwake)) {
            val seek = seeks
            l.seek(::place, ::soughtHere.takeIf { here }) { rev -> placed(rev, seek) }
            positionFlow.value = at
            if (elsewhere) {
                positionHeldUntil = now() + 2_000 // until the session says where it is now
            } else if (state.value.status != PlayerStatus.Error && currentPlayerId() == songHere) { // (after an error: where the next try starts)
                strayed = engineKey?.let { Strayed(Follow.Said(it, null, (at * 1000).toLong())) }
                if (isLiveTranscodeUnseekable(songHere)) {
                    seekLiveTranscode(songHere!!, at, exo.playWhenReady)
                } else {
                    // the active device seeks at once: the session's answer is its own word, and is not applied again
                    seekOut = true
                    engineKey?.let { ownWords.say(Follow.Said(it, null, (at * 1000).toLong())) }
                    exo.seekTo((at * 1000).toLong())
                }
            }
            return
        }
        soughtHere()
        positionFlow.value = at
        if (state.value.status != PlayerStatus.Error && currentPlayerId() == songHere) {
            if (isLiveTranscodeUnseekable(songHere)) {
                seekLiveTranscode(songHere!!, at, exo.playWhenReady)
            } else {
                exo.seekTo((at * 1000).toLong())
            }
        }
        scheduleSave()
    }

    override fun setOrder(order: PlaybackOrder) {
        settings.order = order // this device's own setting stays
        linkFlow.value?.let {
            it.setMode(order)
            return
        }
        queue.changeOrder(order) // the queue keeps the context's own order (search results, a radio) to come back to
    }

    override fun setStopAfterCurrent(on: Boolean) {
        if (command("stopAfterCurrent", buildJsonObject { put("on", on) })) return
        queue.stopAfterCurrent = on
        stateFlow.update { it.copy(stopAfterCurrent = on) }
        refreshPreload()
    }

    override fun queueAdd(ids: List<String>, next: Boolean) {
        val said = Toast(if (next) "将在下一首播放" else "已加入播放队列")
        // said once it is so (rule M3): a server that refuses, or cannot be reached, has its own words
        linkFlow.value?.let { l ->
            l.send("add", buildJsonObject { put("ids", JsonArray(ids.map(::JsonPrimitive))); put("next", next) }) { session?.say(said) }
            return
        }
        queue.add(ids, next)
        session?.say(said)
    }

    override fun queueMove(move: QueueMove) {
        val fields = buildJsonObject {
            put("order", JsonArray(move.order.map(::JsonPrimitive)))
            put("keys", JsonArray(move.keys.map(::JsonPrimitive)))
            put("manual", move.toManual)
        }
        if (!command("move", fields)) queue.move(move.order, move.keys, move.toManual)
    }

    override fun queueRemove(entryIds: List<String>) {
        if (!command("remove", buildJsonObject { put("entries", JsonArray(entryIds.map(::JsonPrimitive))) })) queue.remove(entryIds)
    }

    override fun queueClear(manual: Boolean) {
        val songs = if (manual) queue.entries.filter { it.manual }.map { it.trackId } else emptyList()
        // not asked before, but the songs queued by hand can be had back (rule W6; the rest of a list cannot, as yet)
        fun cleared() {
            if (songs.isNotEmpty()) session?.say(Toast("已清除手动加入的歌曲", actionLabel = "撤销") { queueAdd(songs) })
        }
        if (command("clear", buildJsonObject { put("manual", manual) }) { cleared() }) return
        queue.clear(manual)
        cleared()
    }

    override fun queueJump(entryId: String) {
        if (command("jump", buildJsonObject { put("entry", entryId) })) return
        failures = 0
        queue.jump(entryId)?.let { load(it, autoplay = true) }
    }

    /** Takes over a saved queue: its song at its position, paused. (Without Sonus Connect v2: with it, the session is
     *  kept on the server and continues where it stopped, rule 6.) */
    fun continueQueue(q: RemoteQueue, label: String) {
        if (linkFlow.value != null) return
        queue.adopt(PlayContext("queue", "continue", label), q.trackIds, q.current)?.let { load(it, autoplay = false, at = q.position) }
    }

    // ---------------------------------------------------------------- Sonus Connect version 2: the session

    /** The session changed: its queue is shown; this device's player follows it while this is the active device, and is
     *  stopped at once otherwise (rule 4). [welcome]: it is the first one of a connection. */
    fun applySession(s: PlaybackSession, q: SessionQueue, here: Boolean, welcome: Boolean = false) {
        listen()
        val before = remote
        val unheard = if (welcome) ownWords.drop() else emptyList()
        ownWords.hear(s)
        wish?.let { if (s.rev >= it.rev || (welcome && it.rev != Long.MAX_VALUE)) forget() }
        if (welcome) {
            telling = null
            nothingOut()
            // (the player went on at once when a pause was taken back, and nobody has heard of the play: should the session be
            // nobody's by now, it plays by itself)
            if (playsHere && wish?.let { it.play && !it.told } == true) alone = true
        }
        // something was done here that the session may not know. When it is this device's, it is told; also when it is nobody's, or
        // another device has it paused, and this one plays by itself: it plays on until the session is told ([tell]). Paused
        // again meanwhile, it only says where, but for a song it went on to by itself, which takes the same way
        val back = welcome || alone
        val done = alone || telling != null || (welcome && (sought || wish?.let { !it.play && !it.told } == true))
        if (done && !here && telling == null) s.current?.takeIf { it.trackId == goneOnTo && it.key != engineKey }?.let { arrivedAt(it.key) }
        val then = if (done && !here) Follow.alone(s, engineKey) else Follow.Alone.Over
        val nobodys = then == Follow.Alone.GoesOn && s.activeDevice == null
        val stays = here || (then != Follow.Alone.Over && (telling != null || (alone && (playsHere || (nobodys && songOver)))))
        // (it stopped by itself (rule T9), and another device had it since: where that left it, unless a place was asked for here)
        val left = !lost || sought || s.lastDevice?.id == linkFlow.value?.id
        val leftAt = if (!stays && left && (nobodys || (sought && then == Follow.Alone.GoesOn))) placeHere else null
        val first = if (here && back) Follow.back(s, playerNow(), before, unheard) else Follow.Back.Follow
        val over = first == Follow.Back.Ended || first == Follow.Back.Failed // (that is said first, and a pause holds the next song)
        if (welcome && here && (if (over) wish?.play == true else wish?.told == false && wish?.play == s.playing && !sought)) forget()
        val differs = welcome && here && !over && ((wish != null && wish?.play != s.playing) || (sought && s.current?.key == engineKey))
        alone = stays && !here
        if (s.current?.key == engineKey) telling?.sees(s, before, linkFlow.value?.serverNow ?: s.at)
        if (!stays) telling = null
        val tells = telling != null || alone || differs
        if (welcome && !tells) sought = false
        remote = s
        positionHeldUntil = 0
        val cur = s.current
        val ctx = s.context?.let { PlayContext(it.kind, it.id, it.label) }
        queue.mirror(ctx, q.order, q.pointer, q.manual.map { it.key to it.trackId }, cur?.trackId, cur?.key, SessionModes.parse(s.mode), s.stopAfterCurrent)
        // which play it is that sounds here from now on
        countHere(
            when {
                !stays || cur == null -> heard.leave()
                !serverCounts -> heard.settle()
                tells && cur.key != engineKey -> emptyList() // (still the song before)
                else -> heard.follow(cur.trackId, s.play)
            },
        )
        if (cur != null) ensureRenditions(*(listOf(cur.trackId) + queue.entries.take(19).map { it.trackId }).toTypedArray())
        learn(listOfNotNull(cur?.trackId.takeIf { !stays }, s.next))
        if (!stays) showElsewhere(s)
        if (leftAt != null) sayPlace(s, leftAt)
        if (tells) {
            if (telling == null) tell(s)
        } else if (here) {
            follow(s, before, first)
            // (it is as it was asked for, whoever did it)
            if (first == Follow.Back.Follow && wish?.told == false && wish?.play == s.playing) forget()
        }
        // what was heard of songs left behind; of the one that is on it is said with each report
        tellHeard(all = welcome || !stays)
        stateFlow.update { it.copy(queueVersion = it.queueVersion + 1) }
        sessionPlayer.refresh()
    }

    /** The player does what the session [s] says, or says itself how it stands: [first]. [moved]: somebody wants it at another
     *  place. */
    private fun follow(s: PlaybackSession, before: PlaybackSession?, first: Follow.Back, moved: Boolean = false) {
        when (first) {
            Follow.Back.Follow -> {
                if (moved) nothingOut()
                followHere(s, before, own = !moved && ownWords.isOwn(s), moved = moved)
            }
            Follow.Back.Ended -> sayEnded()
            Follow.Back.Failed -> sayFailed()
            Follow.Back.State -> {
                loadedSaid = false
                sayState()
            }
        }
        // the system's pause, when it could not be said as it was made (the session was still at the song before, say)
        if (wish?.let { it.held && !it.told } == true) sayState()
    }

    /** It plays, or will as soon as it has the song. */
    private val playsHere: Boolean
        get() = if (fetching) state.value.isActive else exo.playWhenReady && state.value.status != PlayerStatus.Error

    /** Where it is in the song that is on, in seconds: after an error, and while the song is being read, where it will start. */
    private val placeHere: Double
        get() = if (fetching || state.value.status == PlayerStatus.Error) position.value else currentPositionSec()

    /** The song the session is at is over here. */
    private val songOver: Boolean get() = goneOnTo != null || exo.playbackState == Player.STATE_ENDED

    /**
     * What was done here while the server could not be told becomes the session's ([first], as it is now): where the player is in
     * the song, unless the session is at another entry, then that it plays, or was paused; after a seek alone only the place.
     * What the person hears goes on, where it is, until the session has it, and only then is that followed; a song that is over
     * here is said to be then. Each command is for the session as it is known here: when somebody asked for something else
     * meanwhile it is refused, and what to say is decided again, the last time for whatever the session is (a device that keeps
     * sending). Another device that plays has the last word.
     */
    private fun tell(first: PlaybackSession) {
        val l = linkFlow.value ?: return
        val t = Telling(first).also { telling = it }
        scope.launch {
            var placed = false // the session has the place here
            var tries = 0
            while (telling === t) {
                val s = remote ?: break
                val other = s.activeDevice != null && s.activeDevice != l.id
                val play = if (alone) playsHere else wish?.play // (null: that is as the session says)
                val goesOn = s.current != null && s.current?.key == engineKey && !t.moved
                val ms = placeOf(s, placeHere)
                val rev = s.rev.takeIf { tries < 5 }
                fun say(playing: Boolean?, at: Long) = engineKey?.takeIf { goesOn }?.let { ownWords.say(Follow.Said(it, playing, at)) }
                var last = true
                val reply = when {
                    s.current == null || (other && (s.playing || play != true)) -> null
                    goesOn && !songOver && !placed && ms != s.positionMs -> {
                        last = false
                        t.says(ms)
                        say(null, ms)
                        l.ask("seek", rev) { put("positionMs", ms) }
                    }
                    play == true && !other && !s.playing -> {
                        say(true, s.positionMs)
                        t.asksToPlay = true
                        l.ask("play", rev)
                    }
                    (play == true && other) || (alone && goesOn && songOver) -> {
                        say(play, s.positionMs)
                        t.asksToPlay = play == true
                        l.ask("transfer", rev) { put("to", l.id); put("play", play == true) }
                    }
                    play == false && s.playing -> l.ask("pause", rev)
                    else -> null // it is so
                }
                if (telling !== t) return@launch
                t.asksToPlay = false
                val ended = t.ended.also { t.ended = false }
                if (ended && reply?.arrived == true && !reply.ok) rested = true // (it was not done: who plays by now pressed it)
                when {
                    // (the server has it play, and it does not any more: paused, then)
                    ended && reply?.ok == true -> if (wish?.play != false) wish = Wish(false)
                    reply?.ok == true && !last -> placed = true
                    reply?.code == "stale" -> tries = if (remote?.rev != s.rev) tries + 1 else 5
                    reply?.arrived == false -> telling = null // the connection is gone: the next one's session begins this anew
                    // (paused meanwhile, by headphones pulled out say, and nobody has told that: it is told, too)
                    reply?.ok == true && wish?.let { !it.told && it.play != (remote?.playing == true) } == true -> Unit
                    else -> {
                        if (reply?.ok == false) { // refused: as the session says
                            alone = false
                            wish = null
                        }
                        told(t)
                    }
                }
            }
            l.tookOver()
        }
    }

    /** The session has been told what was done here ([t]): from now on it is followed. */
    private fun told(t: Telling) {
        val l = linkFlow.value ?: return
        val s = remote ?: return
        telling = null
        sought = false
        if (wish?.told == false) forget()
        if (s.activeDevice != l.id) {
            alone = false
            applySession(s, l.queue, here = false)
            return
        }
        s.current?.let { if (serverCounts) countHere(heard.follow(it.trackId, s.play)) }
        follow(s, s, Follow.back(s, playerNow(), s.takeIf { !t.moved && s.playing == playsHere }), t.moved)
        stateFlow.update { it.copy(queueVersion = it.queueVersion + 1) }
        sessionPlayer.refresh()
    }

    /** It played by itself and was paused again: the session [s], nobody's, is left where that was. */
    private fun sayPlace(s: PlaybackSession, at: Double) {
        val l = linkFlow.value ?: return
        positionFlow.value = at
        val ms = placeOf(s, at)
        if (ms != s.positionMs) scope.launch { l.ask("seek", s.rev) { put("positionMs", ms) } }
    }

    /** That place in the song of [s] as the server takes it, in ms: not past the end it knows. */
    private fun placeOf(s: PlaybackSession, seconds: Double): Long =
        (seconds * 1000).toLong().coerceIn(0, if (s.durationMs > 0) s.durationMs else Long.MAX_VALUE)

    /** The connection is gone. What the player went on to by itself is shown in the queue, too, until the session is told. */
    fun connectionLost() {
        if (goneOnTo != null && goneOnTo != queue.current && queue.peek() == goneOnTo) queue.next(ended = true)
    }

    /** Signing out, or another sign-in: what was heard is said while the session's connection is still there. */
    fun leaveSession() {
        listen()
        tellHeard()
        countHere(heard.leave())
    }

    /** Songs the session names and this library does not have (an album added since it was read) are read, once. */
    private fun learn(ids: List<String>) {
        val s = session ?: return
        for (id in ids) {
            if (s.lib.track(id) != null || !asked.add(id)) continue
            quietly {
                if (!s.fetch(id) || session !== s) return@quietly
                stateFlow.update { it.copy(queueVersion = it.queueVersion + 1) }
                refreshPreload()
                sessionPlayer.refresh()
            }
        }
    }

    private fun showElsewhere(s: PlaybackSession) {
        ticket++
        if (engineKey != null || exo.mediaItemCount > 0) {
            exo.stop() // the device playback left stops at once
            exo.clearMediaItems()
        }
        heard.cut()
        ownWords.drop()
        if (s.activeDevice == null) forget() else wish = null
        sought = false
        nothingOut()
        strayed = null
        engineKey = null
        goneOnTo = null
        overPlay = null
        fetching = false
        lost = false
        transcodeOffsetSec = 0.0
        pendingMidStartTrackId = null
        pendingMidStartAtSec = 0.0
        val t = session?.lib?.track(s.current?.trackId)
        stateFlow.update {
            it.copy(
                trackId = s.current?.trackId, error = null,
                status = if (s.current == null) PlayerStatus.Stopped else if (s.playing) PlayerStatus.Playing else PlayerStatus.Paused,
                duration = if (s.durationMs > 0) s.durationMs / 1000.0 else t?.duration ?: 0.0,
                qualityBadge = null, qualityIsLossless = false,
            )
        }
        positionFlow.value = sessionPosition(s) / 1000.0
        if (s.playing) startTicker()
    }

    /** Where the session is now, in ms. */
    private fun sessionPosition(s: PlaybackSession): Long = s.positionAt(linkFlow.value?.serverNow ?: s.at)

    /** The player as [Follow] sees it. */
    private fun playerNow() = PlayerNow(
        state = when {
            state.value.status == PlayerStatus.Error -> if (lost) PlayerNow.State.Lost else PlayerNow.State.Failed
            fetching -> PlayerNow.State.Loading
            else -> when (exo.playbackState) {
                Player.STATE_ENDED -> PlayerNow.State.Ended
                Player.STATE_READY -> PlayerNow.State.Ready
                Player.STATE_BUFFERING -> PlayerNow.State.Loading
                else -> PlayerNow.State.None
            }
        },
        key = engineKey, positionMs = (currentPositionSec() * 1000).toLong(), playing = exo.playWhenReady,
        goneOnTo = goneOnTo, overPlay = overPlay, rested = rested, failedRev = toldRev,
        suppressed = exo.playbackSuppressionReason != Player.PLAYBACK_SUPPRESSION_REASON_NONE,
    )

    /** The active device's player made to match the session ([Follow]): the current entry loaded, the position (when more
     *  than 1.5 s off), playing or paused, the next song preloaded. [moved]: somebody wants it at another place. */
    private fun followHere(s: PlaybackSession, before: PlaybackSession?, own: Boolean, moved: Boolean = false) {
        val want = sessionPosition(s)
        val player = playerNow()
        val known = strayed?.takeIf { s.rev >= it.from } // (the place that was asked for here)
        // (a word from before that place, the song's start say, is not what brought the session there after it)
        val ours = own && (known == null || s.positionMs == known.said.positionMs || !ownWords.awaits(known.said))
        if (known != null && (!known.refused || !ours || !Follow.isFar(player.positionMs, want))) strayed = null
        val jumped = moved || known != null || Follow.jumped(before, s, linkFlow.value?.serverNow ?: s.at)
        when (val step = Follow.of(s, player, want, jumped, ours)) {
            Follow.Stop -> {
                ticket++
                if (engineKey != null) exo.stop()
                engineKey = null
                goneOnTo = null
                overPlay = null
                fetching = false
                positionFlow.value = 0.0
                stateFlow.update { it.copy(trackId = null, status = PlayerStatus.Stopped, error = null) }
            }
            is Follow.Load -> {
                strayed = null
                seekOut = false // (that was a place in the song before)
                val samePlay = step.key == engineKey && (player.state == PlayerNow.State.Lost || player.state == PlayerNow.State.Failed)
                engineKey = step.key
                goneOnTo = null
                overPlay = null
                loadedSaid = false
                ownWords.drop()
                load(step.trackId, autoplay = step.play && allowed(true), at = step.positionMs / 1000.0, samePlay = samePlay)
            }
            is Follow.Arrived -> {
                // the player is there already (it went on by itself): only the entry is new
                arrivedAt(step.key)
                sayState()
                refreshPreload()
            }
            is Follow.Rest -> {
                rested = true
                exo.pause() // (it may still be waiting to go on: for the server's answer after an error, or at the end of the song)
                positionFlow.value = step.positionMs / 1000.0
                if (state.value.status != PlayerStatus.Error) setStatus(PlayerStatus.Paused)
            }
            Follow.Wait -> if (lost && s.rev != toldRev && goneOnTo == null) sayHere("paused") // it was said of a session that had changed meanwhile
            is Follow.Keep -> {
                if (fetching) {
                    step.seekMs?.let { positionFlow.value = it / 1000.0 }
                    if (allowed(s.playing)) setStatus(if (s.playing) PlayerStatus.Loading else PlayerStatus.Paused)
                    return
                }
                val play = step.play?.takeIf(::allowed)
                // (not before a place that was asked for here after that: it is still to be sent)
                step.seekMs?.takeIf { (jumped || !ahead) && linkFlow.value?.placeWaits != true }?.let {
                    val at = it / 1000.0
                    sayPositionAt = now() + 500
                    // (a seek made here that is still on its way comes after this one. When it is the answer to such a seek that
                    // brings the player here, nothing else made it go: what it said until now is still its own word)
                    if (known == null || before !== s) ownWords.drop()
                    if (isLiveTranscodeUnseekable(s.current?.trackId)) {
                        seekLiveTranscode(s.current!!.trackId, at, play ?: exo.playWhenReady)
                        return
                    }
                    exo.seekTo(it)
                    positionFlow.value = at
                }
                if (play == true) {
                    setStatus(PlayerStatus.Loading)
                    startSound()
                    startTicker()
                } else if (play == false) {
                    exo.pause()
                    setStatus(PlayerStatus.Paused)
                }
                refreshPreload()
            }
        }
    }

    /** A song this library does not have (a session named it: added since the library was read): the player is silent (the song
     *  before must not sound on under this one), the song is read from the server and played. */
    private fun fetchAndLoad(trackId: String, autoplay: Boolean, at: Double, samePlay: Boolean) {
        val from = session ?: return
        fetching = true
        changing = true
        exo.stop()
        exo.clearMediaItems()
        changing = false
        val my = ticket
        val s = remote?.takeIf { it.current?.trackId == trackId }
        positionFlow.value = at
        stateFlow.update {
            it.copy(
                trackId = trackId, duration = (s?.durationMs ?: 0) / 1000.0, error = null, qualityBadge = null, qualityIsLossless = false,
                status = if (autoplay) PlayerStatus.Loading else PlayerStatus.Paused,
            )
        }
        scope.launch {
            val found = try {
                from.fetch(trackId)
            } catch (e: SubsonicException) {
                if (e.isAnswer) false else null
            } catch (_: ServerUnreachableException) {
                null
            }
            if (my != ticket) return@launch
            fetching = false
            // (it may have been paused meanwhile, or moved)
            val plays = state.value.isActive
            when (found) {
                true -> load(trackId, autoplay = plays, at = position.value, samePlay = samePlay)
                false -> {
                    exo.playWhenReady = plays // (as the failure of a song that could be loaded finds it)
                    cannotPlay(s?.now?.title, "服务器上找不到这首歌")
                }
                null -> if (plays) giveUp("连不上服务器，${named(s?.now?.title)}停在这里。") else exo.playWhenReady = false
            }
        }
    }

    /** What the player really did, for the session (the active device only), with `loaded` for a new entry. Nothing is said
     *  of the song before once the player went on to the next by itself, nor without a connection: when it is back,
     *  [applySession] says how things stand. */
    private fun sayHere(event: String) {
        val l = linkFlow.value ?: return
        val key = engineKey ?: return
        if (!l.isActiveHere || !l.isConnected || goneOnTo != null) return
        listen()
        val failed = state.value.status == PlayerStatus.Error
        val p = placeHere
        if (failed) toldRev = remote?.rev ?: 0
        if (event != "failed") ownWords.say(Follow.Said(key, if (event == "position") null else event == "playing", (maxOf(0.0, p) * 1000).toLong()))
        report(l, event, key, p)
        // after how it plays: the answer to `loaded` would have the session where it would be, had the song started at once, and
        // the player would jump there
        if (!loadedSaid && !failed) {
            loadedSaid = true
            val t = session?.lib?.track(currentPlayerId() ?: queue.current)
            // the library's length first, as the server takes it (the player's only when the library has none: right
            // after a gapless change the player can still have the song before's, and a transcoded stream's is a guess)
            val d = t?.duration?.takeIf { it > 0 } ?: exo.duration.takeIf { it != C.TIME_UNSET && it > 0 }?.let { it / 1000.0 }
            l.report(
                "loaded", key, p, d,
                t?.let { SessionNow(it.title, it.artist, it.album, it.albumId, session?.lib?.album(it.albumId)?.coverArt ?: it.coverArt) },
            )
        }
        saidAt = now()
    }

    /** A report with how long the play that is on was heard. False: there is no connection to say it on. */
    private fun report(l: SessionLink, event: String, key: String, seconds: Double): Boolean {
        val p = heard.current?.takeIf { serverCounts && it.ms > 0 }
        val what = p?.let(heard::saying)
        val w = wish?.takeIf { event == "paused" && !it.play }
        w?.told = true
        val over = ending
        // (after a wait for data, or a call, the session's clock has run on: this sets it right)
        val number = if (event == "playing") ++playings else 0
        if (number != 0) playingOut = number
        // a command came first: what it asked for has been followed since, and how things are now is said again (an end or a
        // failure is said by itself, once)
        fun again() = engineKey == key && event in STATES && state.value.status != PlayerStatus.Error && exo.playbackState != Player.STATE_ENDED
        return l.report(event, key, seconds, heard = what) { r, late ->
            if (event == "ended" && ending == over) ending = null
            if (r.arrived) {
                if (playingOut == number) playingOut = 0
                if (what != null) heard.told(p, what)
            }
            when {
                r.ok -> answered(w, r.rev)
                late && w != null && wish === w -> sayHere("paused") // it stands, whatever came first
                late && again() -> sayState()
                r.arrived -> answered(w, null)
                else -> untold(w)
            }
        }
    }

    /** The player came to the end of the entry it had: the session hears it, and says what follows. */
    private fun entryOver(atSeconds: Double) {
        overPlay = remote?.play ?: 0
        overAt = atSeconds
        sayEnded()
    }

    private fun sayEnded() {
        val l = linkFlow.value ?: return
        val key = engineKey ?: return
        val over = key to (remote?.play ?: 0)
        if (ending == over) return
        ending = over
        if (!report(l, "ended", key, overAt)) ending = null
    }

    /** How the player stands with the session's entry, said as it is now. */
    private fun sayState() {
        when {
            state.value.status == PlayerStatus.Error -> if (lost) sayHere("paused") else sayFailed()
            exo.playbackState == Player.STATE_ENDED -> entryOver(currentPositionSec())
            !exo.playWhenReady -> sayHere("paused")
            exo.isPlaying -> sayHere("playing") // (still loading: said when it plays)
        }
    }

    /** The song cannot play here: the session skips it. Not while it is paused: a session that stopped at the fifth song in
     *  a row would move on again, and again; play tries the song once more. */
    private fun sayFailed() {
        rested = remote?.playing != true
        if (rested) return
        overPlay = remote?.play ?: 0
        sayHere("failed")
    }

    /**
     * On reconnecting while active: still playing (a short network loss) or not. Asked on the connection's thread, but
     * the player may only be read on the main thread (Media3 throws otherwise, and the hello never went out: a phone that
     * lost its connection while playing, as when its screen is off, never got back): read there, waited for a moment.
     * Null when the main thread does not answer in time; the hello then says nothing of it.
     */
    fun resumeState(rev: Long): SessionResume? {
        if (Looper.myLooper() == Looper.getMainLooper()) return resumeHere(rev)
        val answer = AtomicReference<SessionResume?>()
        val read = CountDownLatch(1)
        val posted = Handler(Looper.getMainLooper()).post {
            try {
                answer.set(runCatching { resumeHere(rev) }.getOrNull())
            } finally {
                read.countDown()
            }
        }
        return if (posted && read.await(RESUME_WAIT_MS, TimeUnit.MILLISECONDS)) answer.get() else null
    }

    /** [resumeState], on the main thread. */
    private fun resumeHere(rev: Long): SessionResume? {
        val key = engineKey ?: return null
        if (currentPlayerId() == null && !fetching) return null
        // gone on to the next song meanwhile: the session is still at the one before, which is at its end
        val ms = ((if (goneOnTo != null) overAt else placeHere) * 1000).toLong()
        val plays = playsHere
        ownWords.say(Follow.Said(key, plays, ms)) // (a session that is taken up by it has this place)
        return SessionResume(rev, plays, ms, key)
    }

    // ---------------------------------------------------------------- what was heard, and who counts it (connect.md, Plays)

    /** The session's server counts the plays, by what the devices say they heard. */
    private val serverCounts: Boolean get() = linkFlow.value?.can(ServerCan.Counts) == true

    /** Looks where the sound is (four times a second while it plays, and before anything moves). */
    private fun listen() {
        if (session == null || !exo.isPlaying) return
        heard.sample(exo.currentPosition)
        judge()
    }

    /** The sound stopped: at the end of the song ([end]), or it was paused, or waits for data. */
    private fun soundStopped(end: Boolean = false) {
        heard.sample(exo.currentPosition)
        judge(if (end) exo.currentPosition else 0)
        heard.cut()
    }

    /** The play that is on was heard long enough: it is counted, by the server, which is told now, or by this device when
     *  the server does not. One that waits for its number is left until it has one, or never gets it. [endMs]: the song came
     *  to its end there (how long it is, when nobody knew). */
    private fun judge(endMs: Long = 0) {
        val p = heard.current ?: return
        if (p.counted || p.waits) return
        val t = session?.lib?.track(p.trackId)
        val length = t?.duration?.takeIf { it > 0 }?.let { (it * 1000).toLong() } ?: endMs.takeIf { it > 0 }
            ?: exo.duration.takeIf { it != C.TIME_UNSET && currentPlayerId() == p.trackId } ?: 0
        if (!Scrobbling.enough(p.ms, length)) return
        p.counted = true
        if (p.number == null) {
            countPlay(p)
            return
        }
        tellHeard()
        if (t != null && linkFlow.value?.can(ServerCan.Marks) == false) { // (one that says marks says when it has counted)
            t.playCount++
            t.lastPlayed = System.currentTimeMillis()
            session?.bump()
        }
    }

    /** Plays of a session that never got a number (it had gone elsewhere when the connection was back): counted here. */
    private fun countHere(plays: List<Heard.Play>) {
        for (p in plays) {
            val length = ((session?.lib?.track(p.trackId)?.duration ?: 0.0) * 1000).toLong()
            if (p.counted || !Scrobbling.enough(p.ms, length)) continue
            p.counted = true
            countPlay(p)
        }
    }

    /** Tells the session's server how long its plays were heard: [all], or those that are over. */
    private fun tellHeard(all: Boolean = true) {
        val l = linkFlow.value ?: return
        if (!serverCounts) return
        for (p in heard.untold()) {
            if (!all && p === heard.current) continue
            val what = heard.saying(p) ?: continue
            l.report(what) { heard.told(p, what) }
        }
    }

    // ---------------------------------------------------------------- the player

    private fun currentPlayerId(): String? = if (exo.mediaItemCount > 0) exo.currentMediaItem?.mediaId else null

    private fun itemFor(t: Track, timeOffset: Int = 0): MediaItem {
        val s = session!!
        val req = QualityPolicy.resolveStreamRequest(
            suffix = t.suffix,
            setting = activeNetworkQuality,
            metered = meteredNetwork,
            alwaysOriginal = alwaysOriginal,
            autoDowngradeSteps = auto.lowered,
            serverHasRenditions = s.client.supportsRenditions,
        )
        val tier = req.sonusQuality
        if (tier != null) requestedTiers[t.id] = tier else requestedTiers.remove(t.id)
        val streamUrl = s.client.streamUrl(t.id, transcodeTo = req.transcodeTo, sonusQuality = tier, timeOffset = timeOffset)
        return MediaItem.Builder()
            .setMediaId(t.id)
            .setUri(streamUrl)
            .setMediaMetadata(metadataFor(t))
            .build()
    }

    /** How many steps down the automatic quality may go now: none when it is not in use. */
    private fun mostSteps(): Int =
        if (session?.client?.supportsRenditions != true || alwaysOriginal || activeNetworkQuality != AudioQuality.Auto) 0
        else QualityPolicy.maxAutoDowngradeSteps(meteredNetwork)

    private fun songEnded() {
        if (auto.ended()) Log.i(TAG, "two smooth songs, automatic quality ${auto.lowered} step(s) down")
    }

    private fun isRenditionsFresh(entry: CachedRenditions?): Boolean {
        if (entry == null) return false
        val d = entry.data
        val complete = d.loudness != null && d.renditions.size >= if (d.sourceLossless) 4 else 2
        val ttl = if (complete) RENDITIONS_TTL_COMPLETE_MS else RENDITIONS_TTL_INCOMPLETE_MS
        return now() - entry.fetchedAtMs < ttl
    }

    private fun ensureRenditions(vararg ids: String?) {
        val s = session ?: return
        if (!s.client.supportsRenditions) return
        val need = ids.filterNotNull().filter { it.isNotEmpty() && !isRenditionsFresh(renditionsCache[it]) && renditionsLoading.add(it) }.distinct()
        if (need.isEmpty()) return
        scope.launch {
            try {
                val found = s.client.getSonusRenditions(need)
                val now = now()
                mainHandler.post {
                    need.forEach { renditionsLoading.remove(it) }
                    if (found.isNotEmpty()) {
                        found.forEach { (id, info) -> renditionsCache[id] = CachedRenditions(info, now) }
                        current?.let { cur ->
                            if (cur.id in found) {
                                applyVolume(cur)
                                updateBadge(cur)
                            }
                        }
                    }
                }
            } catch (e: Exception) {
                mainHandler.post { need.forEach { renditionsLoading.remove(it) } }
                Log.i(TAG, "getSonusRenditions: ${e.message}")
            }
        }
    }

    private fun badgeFor(t: Track?): QualityBadgeInfo = if (t == null || elsewhere) {
        QualityBadgeInfo.Empty
    } else {
        QualityPolicy.formatBadge(
            stream = streamHeaders[t.id]?.let { if (it.quality == "original" && it.format == null) it.copy(format = t.suffix) else it },
            renditions = renditionsCache[t.id]?.data,
            track = t,
            requestedTier = requestedTiers[t.id],
        )
    }

    private fun updateBadge(t: Track?) {
        val b = badgeFor(t)
        stateFlow.update { it.copy(qualityBadge = b.text.ifEmpty { null }, qualityIsLossless = b.isLossless) }
    }

    /** What the system's media controls show of a song. */
    fun metadataFor(t: Track): MediaMetadata = MediaMetadata.Builder()
        .setTitle(t.title).setArtist(t.artist).setAlbumTitle(t.album).setAlbumArtist(t.albumArtist)
        .setArtworkUri(session?.trackCoverUrl(t, 512)?.toUri()).setDurationMs((t.duration * 1000).toLong())
        .setIsPlayable(true).setIsBrowsable(false).setMediaType(MediaMetadata.MEDIA_TYPE_MUSIC)
        .build()

    /** What the system's media controls show of the session's song when another device plays it (it may not be in this
     *  library: the session says what it is). */
    fun metadataFor(s: PlaybackSession): MediaMetadata {
        session?.lib?.track(s.current?.trackId)?.let { return metadataFor(it) }
        val now = s.now
        return MediaMetadata.Builder()
            .setTitle(now?.title).setArtist(now?.artist).setAlbumTitle(now?.album)
            .setArtworkUri(now?.coverArt?.let { session?.client?.coverUrl(it, 512)?.toUri() })
            .setIsPlayable(true).setIsBrowsable(false).setMediaType(MediaMetadata.MEDIA_TYPE_MUSIC)
            .build()
    }

    /** What to load after [currentId]: what the queue (or the session) says follows. */
    private fun nextItem(currentId: String?): MediaItem? {
        val next = if (linkFlow.value != null) remote?.next else queue.peek()
        return next?.takeIf { it != currentId && it !in noPreload }?.let { session?.lib?.track(it) }?.let(::itemFor)
    }

    /** [samePlay]: the play that is on goes on (another stream of the same song, a song tried again). */
    private fun load(
        trackId: String,
        autoplay: Boolean,
        at: Double = 0.0,
        useTimeOffset: Boolean = false,
        samePlay: Boolean = false,
        directItem: MediaItem? = null,
    ) {
        listen()
        heard.cut()
        ticket++
        lost = false
        fetching = false
        if (goneOnTo == null) overPlay = null
        val t = session?.lib?.track(trackId)
        if (t == null) {
            fetchAndLoad(trackId, autoplay, at, samePlay)
            return
        }
        if (!samePlay) {
            auto.left()
            triedAgain = null
            nowPlayingSent = false
            if (!serverCounts) heard.begin(trackId) // (else the session says whose play it is: applySession)
        }
        stallAskedAt = 0L
        bufferingSinceMs = 0L
        val timeOffset = if (useTimeOffset && at >= 1.0) at.toInt() else 0
        transcodeOffsetSec = timeOffset.toDouble()
        if (!useTimeOffset && at >= 1.0 && session?.client?.supportsRenditions == true) {
            pendingMidStartTrackId = trackId
            pendingMidStartAtSec = at
        } else {
            pendingMidStartTrackId = null
            pendingMidStartAtSec = 0.0
        }
        positionFlow.value = if (timeOffset > 0) transcodeOffsetSec else at
        noPreload -= trackId // tried again now that it comes up
        if (!useTimeOffset) streamHeaders.remove(trackId)
        // the start position is given here only, once (the session's position is not applied again unless the player
        // is more than 1.5 s off it: see followHere)
        val next = nextItem(trackId)
        val items = listOfNotNull(directItem ?: itemFor(t, timeOffset = timeOffset), next)
        ensureRenditions(trackId, next?.mediaId)
        applyVolume(t)
        val badge = badgeFor(t)
        // the state first: the player reports what it does (playing …) from within the calls below
        stateFlow.update {
            it.copy(
                trackId = trackId, duration = t.duration, error = null,
                status = if (autoplay) PlayerStatus.Loading else PlayerStatus.Paused,
                qualityBadge = badge.text.ifEmpty { null }, qualityIsLossless = badge.isLossless,
            )
        }
        changing = true // (the song before stops: that is not this one paused)
        if (!autoplay) exo.pause()
        exo.setMediaItems(items, 0, if (timeOffset > 0) 0L else (at * 1000).toLong())
        exo.prepare()
        changing = false
        if (!autoplay) return
        startSound()
        startTicker()
    }

    /** The song after the current one changed (queued by hand, the order …): load that one early instead. */
    private fun refreshPreload() {
        if (exo.mediaItemCount == 0) return
        val i = exo.currentMediaItemIndex
        if (exo.getMediaItemAt(i).mediaId != songHere) return
        val wanted = nextItem(songHere)
        val have = if (i + 1 < exo.mediaItemCount) exo.getMediaItemAt(i + 1) else null
        if (have?.mediaId == wanted?.mediaId && have?.localConfiguration?.uri == wanted?.localConfiguration?.uri) return
        if (i + 1 < exo.mediaItemCount) exo.removeMediaItems(i + 1, exo.mediaItemCount)
        wanted?.let {
            ensureRenditions(it.mediaId)
            exo.addMediaItem(it)
        }
    }

    private val listener = object : Player.Listener {
        override fun onPositionDiscontinuity(from: Player.PositionInfo, to: Player.PositionInfo, reason: Int) {
            if (session == null || elsewhere) return
            // to where it was it was heard, not what is jumped over; a song that ran into the next one was heard to its end
            val over = reason == Player.DISCONTINUITY_REASON_AUTO_TRANSITION
            heard.sample(from.positionMs)
            judge(if (over) from.positionMs else 0)
            heard.cut()
            if (over) overAt = transcodeOffsetSec + from.positionMs / 1000.0
            if (exo.isPlaying) heard.sample(to.positionMs)
        }

        override fun onMediaItemTransition(item: MediaItem?, reason: Int) {
            if (item == null || reason != Player.MEDIA_ITEM_TRANSITION_REASON_AUTO) return
            val id = item.mediaId
            val l = linkFlow.value
            if (l != null) {
                // the player went on by itself to the preloaded song (gapless): the session moves there on the report
                if (elsewhere) return
                entryOver(overAt)
                goneOnTo = id
                if (serverCounts) heard.goOn(id) else heard.begin(id)
                if (!l.isConnected && queue.peek() == id) queue.next(ended = true) // shown at once while the server can't be told
            } else if (queue.peek() == id) {
                // the player moved on by itself: move the queue there too, then load what comes after
                queue.next(ended = true)
                heard.begin(id)
            } else if (queue.current != id) {
                load(queue.next(ended = true) ?: id, autoplay = true)
                return
            }
            val i = exo.currentMediaItemIndex
            if (i > 0) exo.removeMediaItems(0, i)
            songEnded()
            refreshPreload()
            nowPlayingSent = false
            triedAgain = null
            bufferingSinceMs = 0L
            transcodeOffsetSec = 0.0
            pendingMidStartTrackId = null
            pendingMidStartAtSec = 0.0
            val t = session?.lib?.track(id)
            ensureRenditions(id, nextTrackId)
            applyVolume(t)
            val badge = badgeFor(t)
            stateFlow.update {
                it.copy(
                    trackId = id, duration = t?.duration ?: 0.0, error = null,
                    qualityBadge = badge.text.ifEmpty { null }, qualityIsLossless = badge.isLossless,
                )
            }
            positionFlow.value = 0.0
            if (exo.isPlaying) nowPlaying()
        }

        override fun onAudioSessionIdChanged(audioSessionId: Int) {
            applyVolume(current)
        }

        override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
            val taken = reason == Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_FOCUS_LOSS || reason == Player.PLAY_WHEN_READY_CHANGE_REASON_AUDIO_BECOMING_NOISY
            if (playWhenReady || !taken || changing || !state.value.isActive) return
            // a song that sounds: onIsPlayingChanged comes next, and says it; one that loads, or waits for a call to end, was not
            // playing already
            if (sounds) pausedByTheSystem() else soundTaken()
        }

        override fun onIsPlayingChanged(isPlaying: Boolean) {
            sounds = isPlaying
            if (elsewhere || changing) return
            if (isPlaying) {
                val curId = currentPlayerId()
                if (curId != null && curId == pendingMidStartTrackId && pendingMidStartAtSec >= 1.0 &&
                    streamHeaders[curId]?.quality == "transcode" && !exo.isCurrentMediaItemSeekable && exo.currentPosition < 1_000L
                ) {
                    // Defer reporting 0:00 while STATE_READY reloads this unseekable live transcode at pendingMidStartAtSec.
                    return
                }
                failures = 0
                heard.sample(exo.currentPosition)
                setStatus(PlayerStatus.Playing)
                if (!nowPlayingSent) nowPlaying()
                startTicker()
                sayHere("playing")
            } else {
                soundStopped(end = exo.playbackState == Player.STATE_ENDED)
                if (state.value.status == PlayerStatus.Error) return // (the place it stopped at stands, or the one sought since)
                positionFlow.value = currentPositionSec()
                if (exo.playbackState == Player.STATE_BUFFERING && exo.playWhenReady) {
                    setStatus(PlayerStatus.Loading)
                } else if (!exo.playWhenReady && queue.current != null && state.value.status != PlayerStatus.Stopped) {
                    setStatus(PlayerStatus.Paused) // paused here, by a headset, a call or another app taking the sound
                    scheduleSave(soon = true)
                    sayHere("paused")
                }
            }
        }

        override fun onPlaybackStateChanged(playbackState: Int) {
            when (playbackState) {
                Player.STATE_ENDED -> {
                    soundStopped(end = true)
                    songEnded()
                    val l = linkFlow.value
                    if (l != null) {
                        // the session says what follows. The song the player went on to by itself is over, too, before the
                        // session got there: that is said when it does (Follow.Arrived)
                        if (!elsewhere && goneOnTo == null && currentPlayerId() != null) entryOver(currentPositionSec())
                        return
                    }
                    // the last loaded song ended: what follows was not known in advance (repeat one, random, the end)
                    val id = queue.next(ended = true)
                    if (id != null) load(id, autoplay = true) else stop()
                }
                Player.STATE_READY -> {
                    val curId = currentPlayerId()
                    // 1. Mid-song start fell back to 0:00 on an unseekable live transcode (review3 §2 Android #3):
                    //    reload once with timeOffset so Connect takeover / resume / continueQueue lands at the target time.
                    if (curId != null && curId == pendingMidStartTrackId && pendingMidStartAtSec >= 1.0) {
                        val want = pendingMidStartAtSec
                        pendingMidStartTrackId = null
                        pendingMidStartAtSec = 0.0
                        if (streamHeaders[curId]?.quality == "transcode" && !exo.isCurrentMediaItemSeekable && exo.currentPosition < 1_000L) {
                            Log.i(TAG, "mid-song start at ${"%.1f".format(want)}s landed on unseekable transcode; reloading with timeOffset")
                            load(curId, autoplay = exo.playWhenReady, at = want, useTimeOffset = true, samePlay = true)
                            return
                        }
                    }
                    // 2. Non-transcode seekable response to a timeOffset request (review3 §1.2):
                    //    clear transcodeOffsetSec and seek normally via Range so playback doesn't start from 0:00 with a bogus offset.
                    if (transcodeOffsetSec > 0.0 && curId != null) {
                        val q = streamHeaders[curId]?.quality
                        if (q != null && q != "transcode" && exo.isCurrentMediaItemSeekable) {
                            val want = transcodeOffsetSec
                            transcodeOffsetSec = 0.0
                            exo.seekTo((want * 1000).toLong())
                            positionFlow.value = want
                        }
                    }
                    // the library's length stands (the bar, `loaded`); the player's only when the library has none
                    val d = exo.duration
                    val known = session?.lib?.track(curId)?.duration ?: 0.0
                    if (known <= 0 && d != C.TIME_UNSET && d > 0) stateFlow.update { it.copy(duration = d / 1000.0) }
                }
                else -> Unit
            }
        }

        override fun onPlayerError(error: PlaybackException) {
            val changed = findRepresentationChangedError(error)
            if (changed != null) {
                streamEtags.remove(changed.urlKey)
                fun direct(item: MediaItem) = item.buildUpon().setUri(changed.urlKey.toHttpUrl().direct().toString()).build()
                val playing = currentPlayerId()
                if (changed.songId != null && playing != null && changed.songId != playing) {
                    // Preloaded next track changed representation while current track is still audible: drop the stale
                    // preloaded item so the current track plays uninterrupted and next loads fresh on transition.
                    Log.i(TAG, "preloaded ${changed.songId} changed representation; keeping $playing playing")
                    for (i in exo.mediaItemCount - 1 downTo 0) {
                        val item = exo.getMediaItemAt(i)
                        if (i != exo.currentMediaItemIndex && item.mediaId == changed.songId) {
                            if (changed.direct) exo.replaceMediaItem(i, direct(item)) else exo.removeMediaItem(i)
                        }
                    }
                    exo.prepare()
                    return
                }
                val curId = playing ?: queue.current
                if (curId != null) {
                    val resumeAt = currentPositionSec()
                    Log.i(TAG, "stream representation changed for $curId at ${"%.1f".format(resumeAt)}s; reloading cleanly")
                    val directItem = if (changed.direct) exo.currentMediaItem?.let(::direct) else null
                    load(curId, autoplay = exo.playWhenReady, at = resumeAt, samePlay = true, directItem = directItem)
                    return
                }
            }
            val failed = failedSong(error)
            val playing = currentPlayerId()
            if (failed != null && playing != null && failed != playing) {
                // the song loaded early to follow the current one failed (ExoPlayer opens it near the current one's end,
                // and stops on it): not the current song's failure. That one plays on; the other is tried again, not
                // early, when it comes up, and fails there as itself.
                Log.w(TAG, "the preloaded $failed failed (${error.errorCodeName}); $playing plays on", error)
                noPreload += failed
                for (i in exo.mediaItemCount - 1 downTo 0) {
                    if (i != exo.currentMediaItemIndex && exo.getMediaItemAt(i).mediaId == failed) exo.removeMediaItem(i)
                }
                exo.prepare() // from where it stopped, playing as it was
                return
            }
            val t = session?.lib?.track(failed) ?: current
            Log.w(TAG, "$failed failed (${error.errorCodeName})", error)
            if (!exo.playWhenReady && error.isNetwork()) return // paused, and what it had loaded ran out: play tries again
            if (exo.playWhenReady) setStatus(PlayerStatus.Loading)
            positionFlow.value = currentPositionSec()
            when {
                error.isOutput() -> giveUp("声音输出出错，${named(t?.title)}停在这里。")
                error.isDecoding() -> cannotPlay(t?.title, reasonOf(error))
                else -> askWhy(t, error)
            }
        }
    }

    private fun named(title: String?): String = title?.let { "“$it”" } ?: "这首歌"

    private fun reasonOf(error: PlaybackException) = when {
        error.isNetwork() -> "网络错误"
        error.errorCode == PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS || error.errorCode == PlaybackException.ERROR_CODE_IO_FILE_NOT_FOUND -> "服务器上找不到这个文件"
        error.isDecoding() || error.isParsing() -> "这台设备不支持这个格式"
        else -> error.errorCodeName
    }

    /** The stream failed: a server that does not answer now is gone, and nothing is wrong with the song (rule T9). When it
     *  does, a network that was away for a moment gets the song tried once more from the same place, once per place. */
    private fun askWhy(t: Track?, error: PlaybackException) {
        val s = session ?: return
        val my = ticket
        val asking = now()
        scope.launch {
            val there = s.client.answers()
            if (my != ticket || state.value.status == PlayerStatus.Error || state.value.status == PlayerStatus.Stopped) return@launch
            val slow = now() - asking > SLOW_ANSWER_MS
            val at = position.value
            val before = triedAgain
            when {
                !there && !exo.playWhenReady -> Unit // (paused meanwhile: play tries again)
                !there -> giveUp("连不上服务器，${named(t?.title)}停在这里。")
                t != null && (slow || error.isNetwork()) && !(before?.first == t.id && abs(before.second - at) < 1) -> {
                    Log.i(TAG, "${t.id}: the server answers, tried once more at ${"%.1f".format(at)} s")
                    triedAgain = t.id to at
                    load(t.id, autoplay = exo.playWhenReady, at = at, samePlay = true)
                }
                else -> cannotPlay(t?.title, reasonOf(error))
            }
        }
    }

    /** The player has waited for data for long: a server that is gone need not give an error (rule T9). */
    private fun askWhileWaiting() {
        val s = session ?: return
        val my = ticket
        scope.launch {
            if (s.client.answers() || my != ticket || exo.playbackState != Player.STATE_BUFFERING || !exo.playWhenReady) return@launch
            giveUp("连不上服务器，${named(s.lib.track(currentPlayerId())?.title)}停在这里。")
        }
    }

    /** Nothing is wrong with the song: it stays where it is, to be tried again ([resume]). The session hears `paused`. */
    private fun giveUp(message: String) {
        listen()
        ticket++
        lost = true
        // a play, or a song, that was asked for before ends with it: nothing begins to sound later when nobody presses anything (a
        // place that was asked for stands). Has the server one of them already, or gets it yet, that is paused, and is not taken
        // for somebody's new press
        presses++
        lastPlay = false
        telling?.let { it.ended = it.asksToPlay }
        val unsure = linkFlow.value?.musicStopped() == true
        if (unsure) wish = Wish(false) else if (wish?.play == true) wish = null
        rested = remote?.playing != true && !unsure && telling?.ended != true
        if (currentPlayerId() != null) positionFlow.value = currentPositionSec()
        setStatus(PlayerStatus.Error, message) // first: that the player stops now is no pause of the user's
        exo.playWhenReady = false
        exo.stop()
        sayHere("paused")
        session?.say(Toast(message, isError = true, actionLabel = "重试", untilPlaying = true) { resume() })
    }

    /** The song cannot play here: it is skipped, by the session, which says so to every device (error `unplayable`), or by
     *  this one; after five in a row, or at the end, it stops on the error (rule T8). */
    private fun cannotPlay(title: String?, reason: String) {
        val name = named(title)
        if (wish?.let { it.play && !it.told } == true) wish = null
        if (linkFlow.value != null) {
            setStatus(PlayerStatus.Error, "无法播放$name：$reason")
            // a song the player went on to by itself is reported once the session is there too (Follow.Arrived): before, the
            // entry would be the song before's, and the server would drop the report as stale
            if (goneOnTo == null) sayFailed()
            return
        }
        if (!exo.playWhenReady) { // paused: nothing follows by itself
            setStatus(PlayerStatus.Error, "无法播放$name：$reason")
            return
        }
        val next = if (++failures < MAX_FAILURES) queue.next() else null
        if (next != null) {
            session?.say(Toast("无法播放$name，已跳到下一首。"))
            load(next, autoplay = true)
            return
        }
        val message = if (failures < MAX_FAILURES) "无法播放$name，后面没有歌曲了。" else "无法播放$name；连续 $MAX_FAILURES 首都无法播放，已停止播放。"
        failures = 0
        setStatus(PlayerStatus.Error, message)
        exo.playWhenReady = false
        session?.say(Toast(message, isError = true, actionLabel = "重试", untilPlaying = true) { resume() })
    }

    /** Which song a failure is from: the one whose stream (its address) could not be opened or read, or the one being
     *  decoded; the current one when the failure does not say. ExoPlayer itself names the current song for any stream's
     *  failure, also the early-loaded next one's. */
    private fun failedSong(error: PlaybackException): String? {
        var cause: Throwable? = error.cause
        var uri: android.net.Uri? = null
        while (cause != null && uri == null) {
            uri = when (cause) {
                is HttpDataSource.HttpDataSourceException -> cause.dataSpec.uri
                is UnrecognizedInputFormatException -> cause.uri
                else -> null
            }
            cause = cause.cause
        }
        if (uri != null) {
            for (i in 0 until exo.mediaItemCount) {
                val item = exo.getMediaItemAt(i)
                if (item.localConfiguration?.uri == uri) return item.mediaId
            }
            uri.getQueryParameter("id")?.let { return it }
        }
        // a song that could not be decoded: the one the renderers were reading (the next song's start can be, already)
        val period = (error as? ExoPlaybackException)?.takeIf { it.type == ExoPlaybackException.TYPE_RENDERER }?.mediaPeriodId
        if (period != null) {
            val timeline = exo.currentTimeline
            val index = timeline.getIndexOfPeriod(period.periodUid)
            if (index != C.INDEX_UNSET) {
                val window = timeline.getPeriod(index, Timeline.Period()).windowIndex
                if (window < exo.mediaItemCount) return exo.getMediaItemAt(window).mediaId
            }
        }
        return currentPlayerId()
    }

    private fun setStatus(s: PlayerStatus, error: String? = null) {
        stateFlow.update { it.copy(status = s, error = if (s == PlayerStatus.Error) error else null) }
    }

    /** Four times a second while playing: the position, the counted play, the queue saved (or the session told) every
     *  30 s; while another device plays, the session's position moving on. */
    private fun startTicker() {
        if (ticker?.isActive == true) return
        ticker = scope.launch {
            while (isActive) {
                delay(250)
                val l = linkFlow.value
                if (l != null && elsewhere) {
                    val s = remote ?: break
                    if (!s.playing) break
                    if (now() >= positionHeldUntil) positionFlow.value = s.positionAt(l.serverNow) / 1000.0
                    continue
                }
                if (l != null && sayPositionAt > 0 && now() >= sayPositionAt) {
                    sayPositionAt = 0
                    sayHere("position") // a seek done
                }
                if (!exo.isPlaying) {
                    if (exo.playbackState == Player.STATE_BUFFERING && exo.playWhenReady) {
                        val now = now()
                        if (bufferingSinceMs == 0L) bufferingSinceMs = now
                        if (now - maxOf(bufferingSinceMs, stallAskedAt) >= STALL_MS) {
                            stallAskedAt = now
                            askWhileWaiting()
                        }
                        if (now - bufferingSinceMs >= AutoQuality.LONG_WAIT_MS && auto.waited(mostSteps())) {
                            Log.i(TAG, "waited for data, automatic quality ${auto.lowered} step(s) down (next track)")
                            refreshPreload()
                        }
                    } else {
                        bufferingSinceMs = 0L
                    }
                    if (state.value.status != PlayerStatus.Loading) break
                    continue
                }
                bufferingSinceMs = 0L
                positionFlow.value = currentPositionSec()
                listen()
                if (l != null) {
                    if (now() - saidAt > 30_000) sayHere("position") // at least every 30 s
                } else if (now() - savedAt > 30_000) {
                    scheduleSave(soon = true) // the position, for another device
                }
            }
        }
    }

    private fun nowPlaying() {
        nowPlayingSent = true
        val t = session?.lib?.track(currentPlayerId()) ?: current ?: return
        quietly { session?.client?.scrobble(t.id, submission = false) }
        scheduleSave(soon = true)
    }

    /** A play this device counts itself. */
    private fun countPlay(p: Heard.Play) {
        val s = session ?: return
        val began = p.startedAt ?: return
        quietly {
            s.marks.own(p.trackId) {
                s.client.scrobble(p.trackId, submission = true, startedAt = began)
                s.lib.track(p.trackId)?.let {
                    it.playCount++
                    it.lastPlayed = began
                }
                s.bump()
            }
        }
    }

    /** Applies EBU R128 loudness normalization (using exo.volume for attenuation and LoudnessEnhancer for peak-safe
     *  boost) or legacy ReplayGain when loudness normalization is off. */
    private fun applyVolume(t: Track?) {
        if (loudnessLevel != LoudnessLevel.Off) {
            val loudness = t?.let { renditionsCache[it.id]?.data?.loudness }
            val linear = QualityPolicy.computeLoudnessGain(
                level = loudnessLevel,
                mode = loudnessMode,
                loudness = loudness,
                rgAlbum = t?.albumGain,
                rgTrack = t?.trackGain,
                allowBoost = true,
                rgAlbumPeak = t?.albumPeak,
                rgTrackPeak = t?.trackPeak,
            )
            if (linear <= 1.0) {
                exo.volume = linear.toFloat().coerceIn(0f, 1f)
                setEnhancerBoostMb(0)
            } else {
                exo.volume = 1.0f
                val boostMb = (20.0 * log10(linear) * 100.0).roundToInt().coerceIn(0, 1200)
                setEnhancerBoostMb(boostMb)
            }
            return
        }
        setEnhancerBoostMb(0)
        val gain = if (t == null || replayGain == ReplayGainMode.Off) null
        else if (replayGain == ReplayGainMode.Album) t.albumGain ?: t.trackGain else t.trackGain ?: t.albumGain
        exo.volume = (gain?.let { min(1.0, 10.0.pow(it / 20)) } ?: 1.0).toFloat()
    }

    private fun setEnhancerBoostMb(gainMb: Int) {
        if (gainMb <= 0) {
            runCatching { loudnessEnhancer?.enabled = false }
            return
        }
        val sid = exo.audioSessionId
        if (sid == C.AUDIO_SESSION_ID_UNSET || sid <= 0) return
        runCatching {
            if (loudnessEnhancer == null || enhancerSessionId != sid) {
                runCatching { loudnessEnhancer?.release() }
                loudnessEnhancer = LoudnessEnhancer(sid)
                enhancerSessionId = sid
            }
            loudnessEnhancer?.setTargetGain(gainMb)
            loudnessEnhancer?.enabled = true
        }.onFailure { Log.i(TAG, "LoudnessEnhancer unavailable: ${it.message}") }
    }

    // ---------------------------------------------------------------- continue on another device (without Connect v2)

    private fun scheduleSave(soon: Boolean = false) {
        // with a session the server keeps it (rule 6)
        if (queue.current == null || session == null || linkFlow.value != null) return
        saveJob?.cancel()
        saveJob = scope.launch {
            delay(if (soon) 1 else 1500)
            saveNow()
        }
    }

    private fun saveNow() {
        if (linkFlow.value != null) return
        val s = session ?: return
        val c = queue.current ?: return
        savedAt = now()
        val ids = queue.forServer()
        val at = if (currentPlayerId() == c) currentPositionSec() else position.value
        quietly { s.client.savePlayQueue(ids, c, at) }
    }

    /** Runs a request whose failure only needs logging (now playing, saving the queue). */
    private fun quietly(request: suspend () -> Unit) {
        scope.launch {
            try {
                request()
            } catch (e: ServerUnreachableException) {
                Log.i(TAG, "background request: ${e.message}")
            } catch (e: SubsonicException) {
                Log.i(TAG, "background request: ${e.message}")
            } catch (e: SerializationException) {
                Log.i(TAG, "background request: ${e.message}")
            }
        }
    }

    private companion object {
        const val TAG = "Sonus"
        const val RESUME_WAIT_MS = 1_000L // how long a reconnect's hello waits for the main thread to read the player
        val STATES = setOf("playing", "paused", "position")
        const val STALL_MS = 10_000L // of waiting for data: the server is asked whether it is there, and again each time
        const val SLOW_ANSWER_MS = 2_000L // a server that takes this long to say it is there may have been away
        const val MAX_FAILURES = 5
        const val RENDITIONS_TTL_INCOMPLETE_MS = 30_000L
        const val RENDITIONS_TTL_COMPLETE_MS = 600_000L
    }
}
