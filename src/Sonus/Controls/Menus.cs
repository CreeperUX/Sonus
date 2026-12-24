using Sonus.Core;
using Sonus.Services;
using Microsoft.UI.Xaml.Controls;

namespace Sonus.Controls;

/// <summary>
/// The menus of songs, albums, artists and playlists (rules M1 and M2 of docs/experience/README.md): their items and the order
/// of them are the same everywhere, and what cannot be done is left out rather than shown grey.
/// </summary>
public static class Menus
{
    /// <summary>A song's menu. <paramref name="playlistId"/>: the playlist it is shown in, at <paramref name="index"/> of
    /// <paramref name="shown"/>, when it can be taken out of it; <paramref name="queued"/>: its entry, in the queue panel.</summary>
    public static void Song(IList<MenuFlyoutItemBase> menu, MusicService music, IShell shell, Track t, string? playlistId = null, int index = -1, IReadOnlyList<string>? shown = null, QueueEntry? queued = null)
    {
        t = music.Library.Track(t.Id) ?? t; // (the library may have been read again since the row was made)
        if (queued is not null)
        {
            menu.Add(Ui.Item("立即播放", Glyphs.Play, () => music.QueueJump(queued.Id)));
            menu.Add(Ui.Item("从队列中移除", Glyphs.Delete, () => music.QueueRemove([queued.Id])));
            menu.Add(new MenuFlyoutSeparator());
        }
        else menu.Add(Ui.Item("加入播放队列", Glyphs.Queue, () => Enqueue(music, shell, [t.Id])));
        menu.Add(Ui.Item("下一首播放", Glyphs.Next, () => Enqueue(music, shell, [t.Id], next: true)));
        menu.Add(AddTo(music, shell, [t.Id]));
        if (playlistId is not null && music.Playlist(playlistId) is { Kind: PlaylistKind.User or PlaylistKind.Liked } pl)
            menu.Add(Ui.Item(pl.Kind == PlaylistKind.Liked ? "从我喜欢的音乐中移除" : "从歌单中移除", Glyphs.Delete, () => _ = shell.Run(async () =>
            {
                var undo = await music.RemoveFromPlaylistAsync(pl.Id, index, t.Id, shown);
                shell.ShowToast(new("已移除 1 首", ActionLabel: "撤销", Action: () => _ = shell.Run(undo)));
            })));
        menu.Add(Ui.Item("开始电台", Glyphs.Radio, () => _ = shell.Run(async () => { if (!await music.StartRadioAsync(t.Id)) shell.ShowToast(new("没有找到相似的歌曲。")); })));
        menu.Add(Ui.Item(t.Liked ? "取消喜欢" : "喜欢", t.Liked ? Glyphs.HeartFill : Glyphs.Heart, () => _ = shell.Run(() => music.SetLikedAsync(t.Id, !t.Liked))));
        menu.Add(new MenuFlyoutSeparator());
        menu.Add(Ui.Item("查看艺人", Glyphs.Artist, () => shell.Navigate($"artist:{t.ArtistId}")));
        menu.Add(Ui.Item("查看专辑", Glyphs.Album, () => shell.Navigate($"album:{t.AlbumId}")));
        menu.Add(new MenuFlyoutSeparator());
        menu.Add(Ui.Item("属性", Glyphs.Info, () => shell.ShowProperties(t)));
    }

    /// <summary>The menu of an album's, an artist's or a playlist's page.</summary>
    public static void Page(IList<MenuFlyoutItemBase> menu, MusicService music, IShell shell, string type, string id)
    {
        // the songs as they are when the item is chosen
        IReadOnlyList<string> Songs() => music.ContextOf(type, id).Ids;
        menu.Add(Ui.Item("加入播放队列", Glyphs.Queue, () => Enqueue(music, shell, Songs())));
        menu.Add(Ui.Item("下一首播放", Glyphs.Next, () => Enqueue(music, shell, Songs(), next: true)));
        if (type == "album" && music.Library.Album(id) is { } album)
        {
            menu.Add(AddTo(music, shell, album.TrackIds));
            menu.Add(Ui.Item("查看艺人", Glyphs.Artist, () => shell.Navigate($"artist:{album.ArtistId}")));
        }
        if (type != "playlist" || music.Playlist(id) is not { } p) return;
        if (p is { IsSmart: true, IsMine: true } && music.HasSmartEditor)
            menu.Add(Ui.Item("修改规则", Glyphs.Edit, () => shell.OpenWeb($"smart/{Uri.EscapeDataString(p.Id)}"))); // in the web client (rule L9)
        if (!p.CanBeRenamed) return;
        menu.Add(Ui.Item("重命名", Glyphs.Edit, () => _ = Rename(music, shell, p)));
        menu.Add(Ui.Item("删除歌单", Glyphs.Delete, () => _ = Delete(music, shell, p)));
    }

    /// <summary>The menu of a card, or of an item in the library: play, then what its page offers.</summary>
    public static void Card(IList<MenuFlyoutItemBase> menu, MusicService music, IShell shell, string type, string id)
    {
        menu.Add(Ui.Item("播放", Glyphs.Play, () => music.PlayContext(type, id)));
        menu.Add(Ui.Item("随机播放", Glyphs.Shuffle, () => music.PlayContext(type, id, shuffle: true)));
        menu.Add(new MenuFlyoutSeparator());
        Page(menu, music, shell, type, id);
    }

    /// <summary>Queues songs by hand and says so once they are in the queue (rule M3: not before the server has them).</summary>
    public static void Enqueue(MusicService music, IShell shell, IReadOnlyList<string> ids, bool next = false) => _ = shell.Run(async () =>
    {
        if (ids.Count == 0 || !await music.QueueAddAsync(ids, next)) return;
        shell.ShowToast(new(next ? "将在下一首播放" : ids.Count > 1 ? $"已将 {ids.Count} 首加入播放队列" : "已加入播放队列"));
    });

    /// <summary>"加入歌单": a new playlist, or one of the user's own.</summary>
    private static MenuFlyoutSubItem AddTo(MusicService music, IShell shell, IReadOnlyList<string> ids)
    {
        var add = new MenuFlyoutSubItem { Text = "加入歌单", Icon = KitIcon.Element(Glyphs.Add) };
        add.Items.Add(Ui.Item("新建歌单", Glyphs.Add, () => _ = shell.Run(async () =>
        {
            var p = await music.CreatePlaylistAsync(music.NewPlaylistName, ids);
            shell.ShowToast(new($"已创建“{p.Name}”", ActionLabel: "查看", Action: () => shell.Navigate($"playlist:{p.Id}")));
        })));
        var own = music.Playlists.Where(p => p.IsEditable).ToList();
        if (own.Count > 0) add.Items.Add(new MenuFlyoutSeparator());
        foreach (var p in own)
            add.Items.Add(Ui.Item(p.Name, Glyphs.Playlist, () => _ = shell.Run(() => AddAsync(music, shell, p.Id, ids))));
        return add;
    }

    /// <summary>Adds songs to a playlist. Those it holds already are not added again unless the person says so (rule D4).</summary>
    private static async Task AddAsync(MusicService music, IShell shell, string playlistId, IReadOnlyList<string> ids)
    {
        if (music.Playlist(playlistId) is not { } p) return;
        var (added, there) = p.Split(ids);
        if (added.Count > 0) await music.AddToPlaylistAsync(p.Id, added);
        if (there.Count == 0) { shell.ShowToast(new($"已将 {added.Count} 首加入“{p.Name}”")); return; }
        shell.ShowToast(new(added.Count == 0 ? $"已经在“{p.Name}”里了" : $"已将 {added.Count} 首加入“{p.Name}”，另外 {there.Count} 首已经在里面了",
            ActionLabel: "仍要添加", Action: () => _ = shell.Run(async () =>
            {
                await music.AddToPlaylistAsync(p.Id, there);
                shell.ShowToast(new($"已将 {there.Count} 首加入“{p.Name}”"));
            })));
    }

    private static async Task Rename(MusicService music, IShell shell, Playlist p)
    {
        if (await shell.AskText("重命名歌单", "名称", p.Name) is { Length: > 0 } name && name != p.Name) await shell.Run(() => music.RenamePlaylistAsync(p.Id, name));
    }

    private static async Task Delete(MusicService music, IShell shell, Playlist p)
    {
        if (!await shell.Confirm($"删除“{p.Name}”？", "只删除这个歌单，音乐库里的歌曲不受影响。", "删除")) return;
        await shell.Run(async () =>
        {
            await music.DeletePlaylistAsync(p.Id);
            shell.ShowToast(new($"已删除“{p.Name}”"));
            if (shell.Route == $"playlist:{p.Id}") shell.Navigate("home"); // its page is gone
        });
    }
}
