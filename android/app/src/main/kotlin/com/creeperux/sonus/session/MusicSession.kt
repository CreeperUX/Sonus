package com.creeperux.sonus.session

import android.util.Log
import com.creeperux.sonus.core.Album
import com.creeperux.sonus.core.ArtistInfo
import com.creeperux.sonus.core.LibraryBuilder
import com.creeperux.sonus.core.LibrarySnapshot
import com.creeperux.sonus.core.LyricLine
import com.creeperux.sonus.core.MarksWatch
import com.creeperux.sonus.core.PlayContext
import com.creeperux.sonus.core.Playlist
import com.creeperux.sonus.core.PlaylistEdits
import com.creeperux.sonus.core.PlaylistKind
import com.creeperux.sonus.core.RemoteQueue
import com.creeperux.sonus.core.SearchResult
import com.creeperux.sonus.core.ServerInfo
import com.creeperux.sonus.core.ServerUnreachableException
import com.creeperux.sonus.core.SonusMarks
import com.creeperux.sonus.core.SubsonicClient
import com.creeperux.sonus.core.SubsonicException
import com.creeperux.sonus.core.Track
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import java.net.URI

/** A message for the bottom of the screen, with an optional action. */
data class Toast(
    val text: String,
    val isError: Boolean = false,
    val actionLabel: String? = null,
    /** About a song that stopped on an error: it stays until something plays again. */
    val untilPlaying: Boolean = false,
    val action: (() -> Unit)? = null,
)

/**
 * Everything the app shows and does with the music on one server, for one sign-in (the library half of the Windows
 * app's MusicService): the server, the library and playlists, likes, search. Its state is read on the main thread; its
 * functions are called from the main thread's coroutines. What it shows is what the server reports, except a like:
 * that shows at once and goes back if the server refuses it.
 */
class MusicSession(val client: SubsonicClient, scope: CoroutineScope = MainScope()) {
    private val server = MutableStateFlow(ServerInfo("音乐服务器", "", SubsonicClient.API_VERSION, false))
    private val library = MutableStateFlow(LibrarySnapshot.Empty)
    private val playlists = MutableStateFlow<List<Playlist>>(emptyList())
    private val revision = MutableStateFlow(0)
    private val toasts = MutableSharedFlow<Toast>(extraBufferCapacity = 8)
    private var refreshedAt = 0L
    private var readAt = 0L // when the library was last begun to be read
    private var reads = 0
    private var marksOffered = false

    /** Likes and plays from the user's other devices, and the changes made here that go before them. */
    val marks = MarksWatch(scope, ask = ::askForMarks, use = ::useMarks)

    val serverInfo: StateFlow<ServerInfo> = server.asStateFlow()
    val libraryState: StateFlow<LibrarySnapshot> = library.asStateFlow()
    val playlistsState: StateFlow<List<Playlist>> = playlists.asStateFlow()

    /** Goes up when a song's like, play count or last played changed (the tracks are changed in place). */
    val revisionState: StateFlow<Int> = revision.asStateFlow()
    val toast: SharedFlow<Toast> = toasts.asSharedFlow()
    val online: StateFlow<Boolean> get() = client.isOnline

    val lib: LibrarySnapshot get() = library.value

    fun say(t: Toast) {
        toasts.tryEmit(t)
    }

    fun bump() {
        revision.value++
    }

    // ---------------------------------------------------------------- start and stay in step

    suspend fun start() {
        val started = System.currentTimeMillis()
        server.value = client.connect()
        // the library first, then the playlists (their songs are matched against the library)
        readLibrary()
        val loaded = System.currentTimeMillis()
        val fromServer = client.getPlaylists(::remember)
        mergeUnknown()
        playlists.value = listOf(likedPlaylist(), libraryPlaylist()) + fromServer
        refreshedAt = System.currentTimeMillis()
        Log.i(TAG, "library ${lib.tracks.size} songs in ${loaded - started} ms, playlists done at ${refreshedAt - started} ms")
    }

    private suspend fun readLibrary() {
        val began = System.currentTimeMillis()
        library.value = client.loadLibrary()
        readAt = began
        reads++
    }

    private val unknown = mutableListOf<JsonElement>()

    /** A song from a playlist, the play queue or a radio. Songs the library does not have are kept aside and added by
     *  [mergeUnknown], all at once. */
    fun remember(song: JsonElement): String {
        val id = ((song as JsonObject)["id"] as JsonPrimitive).content
        if (id !in library.value.trackById) synchronized(unknown) { unknown += song }
        return id
    }

    private fun mergeUnknown() {
        val songs = synchronized(unknown) { unknown.toList().also { unknown.clear() } }
            .filter { ((it as JsonObject)["id"] as JsonPrimitive).content !in lib.trackById }
        if (songs.isEmpty()) return
        val albums = lib.albumById.toMutableMap()
        val added = songs.map { LibraryBuilder.trackOf(it, albums) }.distinctBy { it.id }
        if (added.isEmpty()) return
        library.value = LibraryBuilder.group(lib.tracks + added, LinkedHashMap<String, Album>(albums))
        Log.i(TAG, "${added.size} songs from playlists or the queue were not in the library: added")
    }

    /** A song the library does not have yet (an album added since it was read), read and added. False: the server has none. */
    suspend fun fetch(trackId: String): Boolean {
        if (lib.track(trackId) != null) return true
        remember(client.song(trackId) ?: return false)
        mergeUnknown()
        bump()
        return lib.track(trackId) != null
    }

    private fun likedPlaylist() = Playlist(
        id = "liked", name = "我喜欢的音乐", kind = PlaylistKind.Liked, owner = client.login.user,
        entries = lib.tracks.filter { it.liked }.sortedByDescending { it.starredAt ?: Long.MIN_VALUE }.map { it.id },
    )

    private fun libraryPlaylist() = Playlist(
        id = "library", name = "全部歌曲", kind = PlaylistKind.Library, comment = "${URI(client.login.server).authority} 上的整个音乐库",
        entries = lib.tracks.map { it.id },
    )

    private fun rebuildSpecialPlaylists() {
        playlists.value = listOf(likedPlaylist(), libraryPlaylist()) + playlists.value.filter { it.kind == PlaylistKind.User || it.kind == PlaylistKind.ReadOnly }
    }

    fun playlist(id: String): Playlist? = playlists.value.firstOrNull { it.id == id }

    /** Reads the playlists again, and the library when the server's song count changed (another device, a rescan). */
    suspend fun refresh() {
        refreshedAt = System.currentTimeMillis()
        try {
            val n = client.songCount()
            if (n != null && n != lib.tracks.size) readLibrary()
            val fromServer = client.getPlaylists(::remember)
            mergeUnknown()
            playlists.value = listOf(likedPlaylist(), libraryPlaylist()) + fromServer
        } catch (e: ServerUnreachableException) {
            Log.i(TAG, "refresh: ${e.message}")
        } catch (e: SubsonicException) {
            Log.i(TAG, "refresh: ${e.message}")
        }
        lookForMarks()
    }

    // ---------------------------------------------------------------- likes and plays from elsewhere (rule L1)

    /** Connected to the session: whether its server says what changed ([offered]), and its clock − ours, in ms. */
    fun followMarks(offered: Boolean, clockOffset: Long) {
        marksOffered = offered
        if (!offered) return
        marks.from(readAt + clockOffset)
        marks.want()
    }

    fun lookForMarks() {
        if (marksOffered) marks.want()
    }

    private suspend fun askForMarks(since: String?): SonusMarks {
        val was = reads
        val answer = client.marks(since)
        check(was == reads) { "the library was read again meanwhile" } // it is newer (and asked about after that)
        return answer
    }

    private fun useMarks(answer: SonusMarks, skip: (String) -> Boolean) {
        var changed = false
        for (m in answer.songs) {
            val t = lib.track(m.id) ?: continue
            if (skip(m.id) || (t.liked == m.liked && t.starredAt == m.starredAt && t.playCount == m.playCount && t.lastPlayed == m.lastPlayed)) continue
            t.liked = m.liked
            t.starredAt = m.starredAt
            t.playCount = m.playCount
            t.lastPlayed = m.lastPlayed
            changed = true
        }
        if (!changed) return
        bump()
        rebuildSpecialPlaylists()
    }

    /** The app came to the front: refresh at most once a minute. */
    suspend fun onActivated() {
        if (System.currentTimeMillis() - refreshedAt > 60_000) refresh()
    }

    suspend fun goOnline() {
        try {
            client.connect()
            say(Toast("已重新连接服务器"))
            refresh()
        } catch (e: Exception) {
            if (e is ServerUnreachableException || e is SubsonicException) say(Toast(e.message.orEmpty(), isError = true)) else throw e
        }
    }

    // ---------------------------------------------------------------- what plays

    /** The songs of a context: an album, a playlist, an artist, a genre, search results, the library. */
    fun contextOf(kind: String, id: String, ids: List<String>? = null): Pair<PlayContext, List<String>> = when (kind) {
        "album" -> lib.album(id).let { PlayContext(kind, id, it?.title.orEmpty()) to (ids ?: it?.trackIds ?: emptyList()) }
        "playlist" -> playlist(id).let { PlayContext(kind, id, it?.name.orEmpty()) to (ids ?: it?.entries ?: emptyList()) }
        "artist" -> PlayContext(kind, id, lib.artist(id)?.name.orEmpty()) to (ids ?: lib.artistTracks(id))
        "genre" -> PlayContext(kind, id, id) to (ids ?: lib.tracks.filter { it.genre == id }.map { it.id })
        "search" -> PlayContext(kind, id, "搜索“$id”") to (ids ?: emptyList())
        else -> PlayContext("library", "all", "音乐库") to (ids ?: lib.tracks.map { it.id })
    }

    /** A radio from a song: the song, then similar ones from the server (without Last.fm there: songs of the same artist
     *  or genre from the library). */
    suspend fun radioFor(trackId: String): Pair<PlayContext, List<String>>? {
        val seed = lib.track(trackId) ?: return null
        var ids = client.similarSongs(trackId, ::remember).filter { it != trackId }
        mergeUnknown()
        if (ids.isEmpty()) ids = lib.tracks.filter { it.id != trackId && (it.artistId == seed.artistId || it.genre == seed.genre) }.shuffled().take(50).map { it.id }
        if (ids.isEmpty()) return null
        return PlayContext("radio", trackId, "${seed.title} 电台") to (listOf(trackId) + ids)
    }

    suspend fun remoteQueue(): RemoteQueue? {
        val q = client.getPlayQueue(::remember)
        mergeUnknown()
        return q
    }

    // ---------------------------------------------------------------- likes and playlists

    private val likeWanted = HashMap<String, Boolean>()
    private val likeSending = HashSet<String>()

    /**
     * Likes or unlikes a song. The heart changes at once and the server is told after. One request per song is on its
     * way at a time and the last wish is sent last; if the server refuses or cannot be reached, the heart shows what the
     * server has.
     */
    suspend fun setLiked(trackId: String, liked: Boolean) {
        val t = lib.track(trackId) ?: return
        if (t.liked == liked) return
        val before = t.starredAt
        fun show(on: Boolean, at: Long?) {
            val song = lib.track(trackId) ?: t // (the library may have been read again since)
            song.liked = on
            song.starredAt = at
            bump()
            rebuildSpecialPlaylists()
        }
        show(liked, if (liked) System.currentTimeMillis() else null)
        likeWanted[trackId] = liked
        if (!likeSending.add(trackId)) return // the request on its way sends this wish after it
        var server = !liked // what the server has
        try {
            marks.own(trackId) {
                while (true) {
                    val want = likeWanted[trackId] ?: break
                    if (want == server) break
                    client.setStarred(trackId, want)
                    server = want
                }
            }
        } catch (e: Exception) {
            if ((lib.track(trackId) ?: t).liked != server) show(server, if (server) before ?: System.currentTimeMillis() else null)
            if (e is ServerUnreachableException || e is SubsonicException) say(Toast(e.message.orEmpty(), isError = true)) else throw e
        } finally {
            likeSending.remove(trackId)
            likeWanted.remove(trackId)
        }
    }

    private fun own(id: String): Playlist {
        val p = playlist(id) ?: throw IllegalStateException("找不到这个歌单。")
        if (!p.isEditable) throw IllegalStateException("这是别人的歌单，只能播放，不能修改。")
        return p
    }

    /** A playlist as it is now, in the place of the one before. */
    private fun show(p: Playlist) {
        playlists.value = playlists.value.map { if (it.id == p.id) p else it }
    }

    suspend fun createPlaylist(name: String, trackIds: List<String>): Playlist {
        val id = client.createPlaylist(name, trackIds)
        val fromServer = client.getPlaylists(::remember)
        mergeUnknown()
        playlists.value = listOf(likedPlaylist(), libraryPlaylist()) + fromServer
        return (if (id != null) playlist(id) else fromServer.filter { it.name == name }.maxByOrNull { it.changed })
            ?: throw IllegalStateException("歌单已创建，但没能读回来。")
    }

    /** The name a new playlist gets by itself (rule L5): "我的歌单 #3". */
    fun newPlaylistName() = "我的歌单 #${playlists.value.count { it.kind == PlaylistKind.User } + 1}"

    suspend fun renamePlaylist(id: String, name: String) {
        val p = playlist(id)?.takeIf { it.canRename } ?: own(id)
        client.updatePlaylist(id, name = name)
        show((playlist(id) ?: p).copy(name = name, changed = System.currentTimeMillis()))
    }

    suspend fun deletePlaylist(id: String) {
        if (playlist(id)?.canRename != true) own(id)
        client.deletePlaylist(id)
        playlists.value = playlists.value.filter { it.id != id }
    }

    /** Adds songs at the end. Those the playlist holds already are left out and answered, unless [again]: added all the
     *  same (rule D4). */
    suspend fun addToPlaylist(id: String, trackIds: List<String>, again: Boolean = false): PlaylistEdits.Adding {
        if (id == "liked") {
            val (held, new) = trackIds.distinct().partition { lib.track(it)?.liked == true }
            new.forEach { setLiked(it, true) }
            return PlaylistEdits.Adding(new, held)
        }
        val entries = own(id).entries
        val adding = if (again) PlaylistEdits.Adding(trackIds, emptyList()) else PlaylistEdits.adding(entries, trackIds)
        if (adding.new.isEmpty()) return adding
        client.updatePlaylist(id, add = adding.new)
        own(id).let { show(it.copy(entries = it.entries + adding.new, changed = System.currentTimeMillis())) }
        return adding
    }

    /** Removes the song at [index], that copy alone. Answers how to undo it (null: it was not there any more). */
    suspend fun removeFromPlaylist(id: String, index: Int, trackId: String): (suspend () -> Unit)? {
        if (id == "liked") {
            setLiked(trackId, false)
            return { setLiked(trackId, true) }
        }
        val at = PlaylistEdits.placeOf(own(id).entries, trackId, index)
        if (at < 0) return null
        client.updatePlaylist(id, removeIndexes = listOf(at))
        own(id).let { show(it.copy(entries = PlaylistEdits.without(it.entries, at), changed = System.currentTimeMillis())) }
        return { overwrite(id) { PlaylistEdits.with(it, at, trackId) } }
    }

    /** The song at [from] to the place [to]: shown at once, and back where it was when the server refuses. */
    suspend fun movePlaylistSong(id: String, from: Int, to: Int) = overwrite(id) { if (from in it.indices) PlaylistEdits.moved(it, from, to) else it }

    /** The API can only replace the songs of a playlist to put them in another order. One such change at a time. */
    private suspend fun overwrite(id: String, change: (List<String>) -> List<String>) = overwriting.withLock {
        val before = own(id)
        val entries = change(before.entries)
        if (entries == before.entries) return@withLock
        show(before.copy(entries = entries, changed = System.currentTimeMillis()))
        try {
            client.overwritePlaylist(id, entries)
        } catch (e: Exception) {
            playlist(id)?.takeIf { it.entries == entries }?.let { show(it.copy(entries = before.entries)) }
            throw e
        }
    }

    private val overwriting = Mutex()

    /** The page of this server's web client where the rules of a smart playlist are changed (rule L9), or null when the
     *  server has none. */
    fun rulesPage(playlistId: String): String? =
        if ("sonusSmartPlaylists" in client.extensions) "${client.login.server.trimEnd('/')}/#/smart/${SubsonicClient.escape(playlistId)}" else null

    // ---------------------------------------------------------------- searching and reading

    suspend fun search(query: String): SearchResult {
        val r = client.search(query)
        return SearchResult(
            r.tracks.filter { lib.track(it) != null },
            r.albums.filter { (lib.album(it)?.trackIds?.size ?: 0) > 0 },
            r.artists.filter { lib.artist(it) != null },
        )
    }

    fun searchPlaylists(query: String) = playlists.value.filter { it.name.contains(query, ignoreCase = true) }

    suspend fun lyrics(t: Track): List<LyricLine>? = client.lyrics(t)

    suspend fun artistInfo(artistId: String): ArtistInfo? = client.artistInfo(artistId)

    /** An album's cover at [px] on-screen pixels, asked for at the size the Windows app asks (the pixels rounded up to
     *  64, 128, 256, 512 or 1024): the same few URLs, so caches keep them. */
    fun coverUrl(albumId: String?, px: Int): String? = lib.album(albumId)?.coverArt?.let { client.coverUrl(it, coverSize(px)) }

    fun trackCoverUrl(t: Track?, px: Int): String? = t?.let { (lib.album(it.albumId)?.coverArt ?: it.coverArt)?.let { art -> client.coverUrl(art, coverSize(px)) } }

    companion object {
        private const val TAG = "Sonus"

        fun coverSize(px: Int): Int = intArrayOf(64, 128, 256, 512, 1024).firstOrNull { it >= px } ?: 1024
    }
}
