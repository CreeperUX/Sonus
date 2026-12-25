package com.creeperux.sonus.core

/** An item of a menu, in the words every client uses (rule M1 of docs/experience/README.md). */
enum class MenuItem(val text: String) {
    Play("播放"),
    Shuffle("随机播放"),
    PlayNow("立即播放"),
    RemoveFromQueue("从队列中移除"),
    MoveUp("上移"),
    MoveDown("下移"),
    AddToQueue("加入播放队列"),
    PlayNext("下一首播放"),
    AddToPlaylist("加入歌单"),
    RemoveFromPlaylist("从歌单中移除"),
    RemoveFromLiked("从我喜欢的音乐中移除"),
    Radio("开始电台"),
    Like("喜欢"),
    Unlike("取消喜欢"),
    GoToArtist("查看艺人"),
    GoToAlbum("查看专辑"),
    Properties("属性"),
    EditRules("修改规则"),
    Rename("重命名"),
    Delete("删除歌单"),
}

/** What the menu of each thing offers, and in which order (rules M1 and M2): groups with a line between them. What cannot be
 *  done is left out. */
object Menus {
    /** A song in a list: [playlist] is the list, when it is one. */
    fun song(liked: Boolean, playlist: Playlist? = null): List<List<MenuItem>> = song(liked, playlist, queued = false)

    /** A song that waits in the queue: [up], [down]: there is somewhere to move it (rule Q2, for who cannot drag). */
    fun queued(liked: Boolean, up: Boolean, down: Boolean): List<List<MenuItem>> = listOf(
        listOfNotNull(MenuItem.PlayNow, MenuItem.RemoveFromQueue, MenuItem.MoveUp.takeIf { up }, MenuItem.MoveDown.takeIf { down }),
    ) + song(liked, null, queued = true)

    private fun song(liked: Boolean, playlist: Playlist?, queued: Boolean) = listOf(
        listOfNotNull(
            MenuItem.AddToQueue.takeIf { !queued }, MenuItem.PlayNext, MenuItem.AddToPlaylist,
            when {
                playlist == null -> null
                playlist.kind == PlaylistKind.Liked -> MenuItem.RemoveFromLiked
                playlist.isEditable -> MenuItem.RemoveFromPlaylist
                else -> null
            },
            MenuItem.Radio, if (liked) MenuItem.Unlike else MenuItem.Like,
        ),
        listOf(MenuItem.GoToArtist, MenuItem.GoToAlbum),
        listOf(MenuItem.Properties),
    )

    val album: List<List<MenuItem>> = listOf(listOf(MenuItem.AddToQueue, MenuItem.PlayNext, MenuItem.AddToPlaylist, MenuItem.GoToArtist))

    val artist: List<List<MenuItem>> = listOf(listOf(MenuItem.AddToQueue, MenuItem.PlayNext))

    /** [rules]: the server has a page where the rules of smart playlists are changed. */
    fun playlist(p: Playlist, rules: Boolean): List<List<MenuItem>> = listOf(
        listOf(MenuItem.AddToQueue, MenuItem.PlayNext),
        listOfNotNull(MenuItem.EditRules.takeIf { rules && p.smart && p.mine }),
        listOfNotNull(MenuItem.Rename.takeIf { p.canRename }, MenuItem.Delete.takeIf { p.canRename }),
    ).filter { it.isNotEmpty() }

    /** On a card, or in the library's list: first to play it, then as on its page. */
    fun card(page: List<List<MenuItem>>): List<List<MenuItem>> = listOf(listOf(MenuItem.Play, MenuItem.Shuffle)) + page
}
