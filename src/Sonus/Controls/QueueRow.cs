using Sonus.Core;
using Sonus.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace Sonus.Controls;

/// <summary>
/// A song in the queue panel: the playing one, or one to come. A double-click or Enter plays it; it is moved by dragging it,
/// or with Alt + ↑ ↓ while it has the focus (rule Q2); the right button opens its menu.
/// </summary>
public sealed class QueueRow : UserControl
{
    private const double Edge = 4; // above and below its cover
    private readonly MusicService _music;
    private readonly Grid _row;
    private readonly Border _line = new() { Height = 2, CornerRadius = new CornerRadius(1), Background = Ui.Brush("AccentMarkBrush"), Visibility = Visibility.Collapsed, IsHitTestVisible = false };

    /// <summary>Its entry in the queue; null: the song that plays.</summary>
    public QueueEntry? Entry { get; }

    /// <summary>It is being dragged (told before anything is dropped).</summary>
    public event Action<QueueRow>? Dragged;
    /// <summary>What is dragged was let go over this row: before it, or after it.</summary>
    public event Action<QueueRow, bool>? Dropped;
    /// <summary>Alt + ↑ (−1) or ↓ (+1).</summary>
    public event Action<QueueRow, int>? Stepped;

    public QueueRow(MusicService music, IShell shell, Track t, QueueEntry? entry)
    {
        _music = music;
        Entry = entry;
        _row = new Grid { ColumnSpacing = 12, Padding = new Thickness(8, Edge, 4, Edge), CornerRadius = new CornerRadius(SonusValues.Corner.Row), Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent) };
        _row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        _row.ColumnDefinitions.Add(new ColumnDefinition());
        _row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        _row.Children.Add(new Artwork(SonusValues.Size.QueueRow - 2 * Edge, false) { Url = music.CoverUrl(t.AlbumId, 96) });
        var title = Ui.Text(t.Title, "CardTitleStyle");
        if (entry is null) title.Foreground = Ui.Brush("AccentTextBrush");
        var text = Ui.Column(1, title, Ui.Text(t.Artist, "MutedTextStyle"));
        text.VerticalAlignment = VerticalAlignment.Center;
        Grid.SetColumn(text, 1); _row.Children.Add(text);
        Content = new Grid { Children = { _row, _line } };
        AutomationProperties.SetName(this, $"{t.Title} · {t.Artist}");
        if (entry is null) return;

        var remove = Ui.IconButton(Glyphs.Close, $"从队列中移除 {t.Title}", (_, _) => music.QueueRemove([entry.Id]), 30, 11);
        Grid.SetColumn(remove, 2); _row.Children.Add(remove);
        IsTabStop = true;
        UseSystemFocusVisuals = true;
        CornerRadius = new CornerRadius(SonusValues.Corner.Row);
        DoubleTapped += (_, _) => music.QueueJump(entry.Id);
        KeyDown += OnKey;
        Motion.BrushFade(_row);
        PointerEntered += (_, _) => _row.Background = Ui.Brush("HoverBrush");
        PointerExited += (_, _) => _row.Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent);
        ContextFlyout = Ui.LazyMenu(menu => Menus.Song(menu, music, shell, t, queued: entry));

        CanDrag = true;
        AllowDrop = true;
        DragStarting += (_, e) =>
        {
            e.Data.SetData("Sonus.QueueEntry", entry.Id); // for this panel only: nothing else takes it
            e.Data.RequestedOperation = DataPackageOperation.Move;
            e.AllowedOperations = DataPackageOperation.Move;
            Opacity = 0.5;
            Dragged?.Invoke(this);
        };
        DropCompleted += (_, _) => Opacity = 1;
        DragOver += (_, e) => { if (Accept(e)) ShowLine(After(e)); };
        DragLeave += (_, _) => _line.Visibility = Visibility.Collapsed;
        Drop += (_, e) =>
        {
            _line.Visibility = Visibility.Collapsed;
            if (Accept(e)) Dropped?.Invoke(this, After(e));
        };
    }

    /// <summary>Whether what is dragged is one of this panel's songs; then it is taken here.</summary>
    internal static bool Accept(DragEventArgs e)
    {
        if (!e.DataView.Contains("Sonus.QueueEntry")) return false;
        e.AcceptedOperation = DataPackageOperation.Move;
        e.DragUIOverride.IsCaptionVisible = false;
        e.DragUIOverride.IsGlyphVisible = false;
        e.Handled = true;
        return true;
    }

    private bool After(DragEventArgs e) => e.GetPosition(this).Y > ActualHeight / 2;

    /// <summary>Where it will go: a line above or below this row.</summary>
    private void ShowLine(bool after)
    {
        _line.VerticalAlignment = after ? VerticalAlignment.Bottom : VerticalAlignment.Top;
        _line.Margin = after ? new Thickness(8, 0, 8, -5) : new Thickness(8, -5, 8, 0); // the middle of the gap
        _line.Visibility = Visibility.Visible;
    }

    private void OnKey(object sender, KeyRoutedEventArgs e)
    {
        if (e.OriginalSource as QueueRow != this) return; // the button in it has keys of its own
        bool alt = Microsoft.UI.Input.InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Menu).HasFlag(Windows.UI.Core.CoreVirtualKeyStates.Down);
        if (e.Key == VirtualKey.Enter) { _music.QueueJump(Entry!.Id); e.Handled = true; }
        else if (alt && e.Key is VirtualKey.Up or VirtualKey.Down) { Stepped?.Invoke(this, e.Key == VirtualKey.Up ? -1 : 1); e.Handled = true; }
    }

    protected override AutomationPeer OnCreateAutomationPeer() => new Peer(this);

    /// <summary>A list item to a screen reader, which can be told to play it.</summary>
    private sealed class Peer(QueueRow row) : FrameworkElementAutomationPeer(row)
    {
        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.ListItem;
        protected override string GetClassNameCore() => nameof(QueueRow);
        protected override string GetHelpTextCore() => row.Entry is null ? "" : "回车播放，Alt + 上下方向键移动";
    }
}
