using System.Text.Json;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Data;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.Storage.Streams;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record Entry(string Path, string Kind, bool Folder, ulong Bytes, string? Error);
    private sealed record DragBatch(long Id, Entry[] Items);

    private readonly ListView items = new() { SelectionMode = ListViewSelectionMode.Extended };
    private readonly ComboBox selector = new() { MinWidth = 160 };
    private readonly TextBlock note = Caption("");
    private readonly TextBlock empty = Caption("Drop files, folders, pictures or text here");
    private readonly TextBlock summary = Label("Your stack");
    private readonly TextBlock progress = Caption("");
    private readonly ProgressBar loading = new() { IsIndeterminate = true, Visibility = Visibility.Collapsed };
    private readonly ToggleSwitch autoClear = new() { Header = "Clear sent references after an accepted copy drop" };
    private readonly ToggleSwitch autoTarget = new() { Header = "Show a drop target near the pointer during a drag" };
    private readonly ToggleSwitch saveRecent = new() { Header = "Keep destination suggestions between sessions" };
    private readonly ListView recentList = new() { SelectionMode = ListViewSelectionMode.None, MaxHeight = 240 };
    private readonly List<string> recent = [];
    private readonly StackPanel status = new() { Spacing = 6, Visibility = Visibility.Collapsed };
    private readonly Button stopTransfer = new() { Content = "Cancel" };
    private readonly Button floatButton = new() { Content = "Float" };
    private readonly TextBlock fitStatus = Paragraph("");
    private readonly Button fitAction = new() { Content = "Open with Fit…", Visibility = Visibility.Collapsed };
    private readonly Button zipReveal = new() { Content = "Show last ZIP", Visibility = Visibility.Collapsed };
    private readonly Button compactCommands = new() { Content = "•••", Visibility = Visibility.Collapsed };
    private readonly Button removeButton = new();
    private readonly Dictionary<long, HashSet<string>> selections = [];
    private readonly StackPanel mainCommands = new() { Orientation = Orientation.Horizontal, Spacing = 8 };
    private readonly StackPanel shelfCommands = Line();
    private long shelf;
    private string shelfName = "", shelfNote = "";
    private bool dirty, updating, transferring, floating;
    private int pendingChanges;
    private SizeInt32 fullSize;
    private PointInt32 fullPosition;
    private bool maximized;
    private DragBatch? outgoing;

    private static TextBlock Paragraph(string text) => new() { Text = text, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };

    private static StackPanel Line(params FrameworkElement[] controls)
    {
        var line = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, VerticalAlignment = VerticalAlignment.Center };
        foreach (var item in controls) line.Children.Add(item);
        return line;
    }

    private static ScrollViewer ScrollLine(params FrameworkElement[] controls) => new()
    {
        Content = Line(controls), HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, HorizontalScrollMode = ScrollMode.Enabled,
        VerticalScrollMode = ScrollMode.Disabled, VerticalScrollBarVisibility = ScrollBarVisibility.Disabled
    };

    private static void AddRow(Grid grid, FrameworkElement item, bool fill = false)
    {
        Grid.SetRow(item, grid.RowDefinitions.Count);
        grid.RowDefinitions.Add(new RowDefinition { Height = fill ? new GridLength(1, GridUnitType.Star) : GridLength.Auto });
        grid.Children.Add(item);
    }

    private void BuildPages()
    {
        ReceivePathsAsync = ReceiveInputs;
        CanClosePreviewAsync = async () =>
        {
            if (pendingChanges > 0 || targetDropping || transferring || outgoing != null)
            {
                Notify("Wait for Shelf to finish or cancel the transfer before closing.", InfoBarSeverity.Warning);
                return false;
            }
            if ((dirty || pendingImages.Count > 0) && !await ConfirmAsync("Close Shelf?", "Session lists, notes and unreviewed links will be lost. Original files and saved clips remain on disk.", "Close")) return false;
            await StopReceiving();
            return true;
        };
        AutomationProperties.SetName(selector, "Active shelf");
        AutomationProperties.SetName(items, "Shelf references");
        AutomationProperties.SetName(recentList, "Recent destinations");
        AutomationProperties.SetName(compactCommands, "Shelf actions");
        selector.SelectionChanged += async (_, _) =>
        {
            if (!updating && selector.SelectedItem is ComboBoxItem { Tag: long id } && id != shelf)
                await GuardAsync(() => Change(new { op = "switch", id }));
        };
        var grid = new Grid { RowSpacing = 8 };
        shelfCommands.Children.Add(ActionButton("New shelf", () => NameShelf(false)));
        shelfCommands.Children.Add(ActionButton("Rename", () => NameShelf(true)));
        AddRow(grid, ScrollLine(selector, shelfCommands, ActionButton("Note…", EditNote)));
        AddRow(grid, note);
        var stack = Card(Row(new FontIcon { Glyph = "\uE7C3" }, summary, Caption("Drag to send a copy")));
        stack.Padding = new Thickness(14, 10, 14, 10);
        HookDrag(stack, null);
        AutomationProperties.SetName(stack, "Drag selected references, or the entire shelf if none selected");
        AddRow(grid, stack);
        imageReview.Click += async (_, _) => await GuardAsync(ReviewImage);
        AddRow(grid, imageReview);
        AddRow(grid, loading);
        empty.HorizontalAlignment = HorizontalAlignment.Center;
        empty.VerticalAlignment = VerticalAlignment.Center;
        empty.IsHitTestVisible = false;
        items.SelectionChanged += (_, _) =>
        {
            if (updating) return;
            selections[shelf] = items.SelectedItems.Cast<ListViewItem>().Select(x => ((Entry)x.Tag).Path).ToHashSet();
            Summary();
        };
        AddRow(grid, Card(new Grid { Children = { items, empty } }), true);
        removeButton.Click += async (_, _) => await GuardAsync(() => Forget(true));
        fitAction.Click += async (_, _) => await GuardAsync(OpenFit);
        zipReveal.Click += async (_, _) => await GuardAsync(ShowZip);
        AddRow(grid, ScrollLine(ActionButton("Copy files", CopyFiles, true), ActionButton("Copy to folder…", () => Transfer(false)),
            ActionButton("Export ZIP…", () => Transfer(true)), zipReveal, fitAction, ActionButton("Text clip…", NewText),
            removeButton, ActionButton("Refresh", Refresh)));
        stopTransfer.Click += async (_, _) => await GuardAsync(Cancel);
        status.Children.Add(Row(new ProgressRing { Width = 20, Height = 20, IsActive = true }, progress, stopTransfer));
        AddRow(grid, status);
        mainCommands.Children.Add(ActionButton("Files", PickFiles));
        mainCommands.Children.Add(ActionButton("Folder", PickFolder));
        mainCommands.Children.Add(ActionButton("Paste", Paste));
        floatButton.Click += async (_, _) => await GuardAsync(Float);
        compactCommands.Flyout = CompactMenu();
        AddPage("Shelf", "\uE8B7", grid, Refresh, Line(mainCommands, compactCommands, floatButton));
        var settings = new StackPanel { Spacing = 12, Children =
        {
            Heading("Floating drop target"), autoTarget,
            Paragraph("While Shelf is open, including when minimized, listen for Windows drag signals. Drop on the target to show the floating shelf. Only dropped data is read. Some apps don’t publish drag signals."),
            Heading("Sending items"), autoClear,
            Paragraph("Only a successful Windows copy drop removes sent references. Clipboard copies, ZIP and folder copies never clear the shelf. Originals are never moved or deleted."),
            Heading("Rusty Fit"), fitStatus, ActionButton("Check again", () => Change(new { op = "checkFit" })),
            Heading("Destination suggestions"), saveRecent, recentList, ActionButton("Clear suggestions", ClearRecent),
            Heading("Local clips"), Paragraph("Pasted pictures and text are saved as PNG and UTF-8 files. They remain after closing so recipients can finish reading. For an HTTPS image link, review the address before choosing Download or Keep link. No automatic downloads."),
            ActionButton("Open clips folder", OpenClips),
            Heading("Manage shelves"), Paragraph("Names, notes and references are session-only. Notes are not sent with the stack. A second Shelf preview can offer a reviewed selection to the first window for approval."),
            ActionButton("Delete active shelf…", DeleteShelf)
        } };
        AddPage("Settings", "\uE713", Card(new ScrollViewer { Content = settings }));
        WatchSetting(autoTarget, "autoTarget");
        WatchSetting(autoClear, "autoClear");
        WatchSetting(saveRecent, "saveRecent");
        InstallDropTarget();
        RegisterReceiver();
        void Shortcut(VirtualKey key, Func<Task> work, VirtualKeyModifiers mods = VirtualKeyModifiers.Control) =>
            AddAccelerator(key, mods, async () => await GuardAsync(work));
        var both = VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift;
        Shortcut(VirtualKey.O, PickFiles);
        Shortcut(VirtualKey.O, PickFolder, both);
        Shortcut(VirtualKey.M, Float);
        Shortcut(VirtualKey.N, () => NameShelf(false));
        Shortcut(VirtualKey.F2, () => NameShelf(true), VirtualKeyModifiers.None);
        Shortcut(VirtualKey.I, EditNote);
        Shortcut(VirtualKey.Tab, () =>
        {
            if (selector.Items.Count > 0) selector.SelectedIndex = (selector.SelectedIndex + 1) % selector.Items.Count;
            return Task.CompletedTask;
        });
        Shortcut(VirtualKey.C, CopyFiles);
        Shortcut(VirtualKey.V, Paste);
        Shortcut(VirtualKey.Insert, Paste, VirtualKeyModifiers.Shift);
        Shortcut(VirtualKey.F, () => Transfer(false), both);
        Shortcut(VirtualKey.S, () => Transfer(true), both);
        Shortcut(VirtualKey.F5, Refresh, VirtualKeyModifiers.None);
        Shortcut(VirtualKey.Delete, () => Forget(false), VirtualKeyModifiers.None);
        Shortcut(VirtualKey.A, () => { items.SelectAll(); return Task.CompletedTask; });
        Shortcut(VirtualKey.Escape, () => { if (outgoing == null) items.SelectedItems.Clear(); return Task.CompletedTask; }, VirtualKeyModifiers.None);
    }

    private MenuFlyout CompactMenu()
    {
        var menu = new MenuFlyout();
        void Add(string label, Func<Task> action)
        {
            var item = new MenuFlyoutItem { Text = label };
            item.Click += async (_, _) => await GuardAsync(action);
            menu.Items.Add(item);
        }
        Add("Add files…", PickFiles);
        Add("Add folders…", PickFolder);
        Add("Paste", Paste);
        Add("New shelf…", () => NameShelf(false));
        Add("Rename shelf…", () => NameShelf(true));
        Add("Shelf note…", EditNote);
        Add("Copy to folder…", () => Transfer(false));
        Add("Export ZIP…", () => Transfer(true));
        Add("Open with Fit…", OpenFit);
        Add("Remove items…", () => Forget(true));
        Add("Manage shelves", Float);
        return menu;
    }

    private void WatchSetting(ToggleSwitch toggle, string op)
    {
        toggle.Toggled += async (_, _) =>
        {
            if (updating) return;
            toggle.IsEnabled = false;
            try
            {
                await GuardAsync(async () =>
                {
                    try { await Change(new { op, enabled = toggle.IsOn }); }
                    catch { await Refresh(); throw; }
                });
            }
            finally { toggle.IsEnabled = true; }
        };
    }

    private async Task ClearRecent()
    {
        if (recent.Count == 0) return;
        if (await ConfirmAsync("Clear suggestions?", "Forget recent destination paths and their counts. The folders themselves are unchanged.", "Clear"))
            await Change(new { op = "clearRecent" });
    }

    private Task Refresh() => Change(new { op = "state" });

    private async Task Change(object request)
    {
        pendingChanges++;
        loading.Visibility = Visibility.Visible;
        try { Render(await CallAsync(request)); }
        finally { if (--pendingChanges == 0) loading.Visibility = Visibility.Collapsed; }
    }

    private void Render(JsonElement state)
    {
        updating = true;
        try
        {
            dirty = state.GetProperty("dirty").GetBoolean();
            long previous = shelf;
            shelf = state.GetProperty("id").GetInt64();
            shelfName = state.GetProperty("name").GetString()!;
            shelfNote = state.GetProperty("note").GetString()!;
            note.Text = shelfNote.Split('\r', '\n')[0];
            note.Visibility = ShowIf(shelfNote.Length > 0);
            ToolTipService.SetToolTip(note, shelfNote);
            selector.Items.Clear();
            foreach (var data in state.GetProperty("shelves").EnumerateArray())
            {
                long id = data.GetProperty("id").GetInt64();
                var choice = new ComboBoxItem { Tag = id, Content = $"{data.GetProperty("name")}  ·  {data.GetProperty("count")}" };
                selector.Items.Add(choice);
                if (id == shelf) selector.SelectedItem = choice;
            }
            foreach (var id in selections.Keys.Where(id => !selector.Items.Cast<ComboBoxItem>().Any(item => (long)item.Tag == id)).ToArray())
                selections.Remove(id);
            foreach (var id in pendingImages.Keys.Where(id => !selector.Items.Cast<ComboBoxItem>().Any(item => (long)item.Tag == id)).ToArray())
                pendingImages.Remove(id);
            UpdateImageReview();
            if (previous == shelf && state.GetProperty("items").GetArrayLength() > items.Items.Count)
                selections.Remove(shelf);
            string? fit = state.GetProperty("fit").GetString();
            fitAction.Visibility = ShowIf(fit != null);
            fitStatus.Text = fit == null ? "Fit not found. Install it in its standard location or place Fit.exe beside the Shelf preview." :
                $"Use Open with Fit to send a reviewed selection of individual files.\n{fit}";
            UpdateZip(state);
            items.Items.Clear();
            foreach (var row in state.GetProperty("items").EnumerateArray()) items.Items.Add(Item(row));
            if (selections.TryGetValue(shelf, out var marks))
                foreach (ListViewItem item in items.Items)
                    if (marks.Contains(((Entry)item.Tag).Path)) items.SelectedItems.Add(item);
            empty.Visibility = ShowIf(items.Items.Count == 0);
            autoClear.IsOn = state.GetProperty("autoClear").GetBoolean();
            autoTarget.IsOn = state.GetProperty("autoTarget").GetBoolean();
            UpdateDropTarget();
            saveRecent.IsOn = state.GetProperty("saved").GetBoolean();
            Recent(state.GetProperty("recent"));
            Summary();
        }
        finally { updating = false; }
    }

    private void Recent(JsonElement data)
    {
        recent.Clear();
        recentList.Items.Clear();
        foreach (var row in data.EnumerateArray())
        {
            string path = row[0].GetString()!;
            recent.Add(path);
            recentList.Items.Add($"{row[1]} completed  ·  {path}");
        }
        if (recent.Count == 0) recentList.Items.Add("No completed transfers yet.");
    }

    private void Summary()
    {
        int selected = items.SelectedItems.Count;
        var entries = (selected == 0 ? items.Items.Cast<ListViewItem>() : items.SelectedItems.Cast<ListViewItem>()).Select(x => (Entry)x.Tag).ToArray();
        int unavailable = entries.Count(x => x.Error != null);
        string scope = selected == 0 ? $"{items.Items.Count} items · entire stack" : $"{selected} of {items.Items.Count} selected";
        summary.Text = unavailable > 0 ? $"{scope} · {unavailable} unavailable" : scope;
        ToolTipService.SetToolTip(summary, $"{entries.Count(x => x.Folder)} folders · {entries.Where(x => !x.Folder).Sum(x => (decimal)x.Bytes):N0} bytes excluding folder contents");
        removeButton.Content = selected == 0 ? "Clear shelf…" : "Remove selected…";
        removeButton.IsEnabled = entries.Length > 0;
        fitAction.IsEnabled = entries.Length > 0 && entries.All(x => !x.Folder && x.Error == null);
    }

    private ListViewItem Item(JsonElement row)
    {
        var item = new Entry(row.GetProperty("path").GetString()!, row.GetProperty("kind").GetString()!,
            row.GetProperty("folder").GetBoolean(), row.GetProperty("bytes").GetUInt64(), row.GetProperty("error").GetString());
        string hint = row.GetProperty("hint").GetString()!;
        string name = Path.GetFileName(item.Path);
        var content = new StackPanel { Spacing = 3, Children =
        {
            Label(name.Length > 0 ? name : item.Path), Caption(item.Error ?? (hint.Length > 0 ? hint : item.Path))
        } };
        FrameworkElement icon = new FontIcon { Glyph = item.Error != null ? "\uE7BA" : item.Folder ? "\uE8B7" : item.Kind switch
        {
            "Image" => "\uEB9F", "Text" => "\uE8D2", _ => "\uE8A5"
        }};
        if (item.Error == null && row.GetProperty("thumbnail").GetString() is { } png)
        {
            using var data = new MemoryStream(Convert.FromBase64String(png));
            using var stream = data.AsRandomAccessStream();
            var bitmap = new BitmapImage();
            bitmap.SetSource(stream);
            icon = new Image { Source = bitmap, Width = 44, Height = 44 };
        }
        var meta = Caption(item.Error != null ? "Unavailable" : item.Folder ? "Folder" : $"{row.GetProperty("bytes").GetUInt64():N0} bytes");
        var mark = new CheckBox { MinWidth = 0, Padding = new Thickness(0) };
        var control = new ListViewItem
        {
            Content = Row(icon, content, Line(meta, mark)), Tag = item, Padding = new Thickness(6, 8, 6, 8),
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
        };
        AutomationProperties.SetName(mark, $"Select {name}");
        mark.SetBinding(CheckBox.IsCheckedProperty, new Binding
        {
            Source = control, Path = new PropertyPath(nameof(ListViewItem.IsSelected)), Mode = BindingMode.TwoWay
        });
        AutomationProperties.SetName(control, $"{name} · {meta.Text}");
        ToolTipService.SetToolTip(control, item.Path);
        HookDrag(control, item);
        control.DoubleTapped += async (_, _) => await GuardAsync(() => Reveal(item));
        var menu = new MenuFlyout();
        menu.Opening += (_, _) => { if (!control.IsSelected) items.SelectedItem = control; };
        void Add(string label, Func<Task> action)
        {
            var command = new MenuFlyoutItem { Text = label };
            command.Click += async (_, _) => await GuardAsync(action);
            menu.Items.Add(command);
        }
        Add("Show in Explorer", () => Reveal(item));
        if (item.Kind == "Text") Add("Copy actual text", () => CopyText(item));
        Add("Copy files", CopyFiles);
        Add("Copy to folder…", () => Transfer(false));
        Add("Export ZIP…", () => Transfer(true));
        if (fitAction.Visibility == Visibility.Visible && !item.Folder) Add("Open with Fit…", OpenFit);
        Add("Remove from shelf…", () => Forget(false));
        control.ContextFlyout = menu;
        return control;
    }

    private Entry[] Selection(bool all = true)
    {
        var selected = items.SelectedItems.Cast<ListViewItem>();
        if (all && items.SelectedItems.Count == 0) selected = items.Items.Cast<ListViewItem>();
        var entries = selected.Select(x => (Entry)x.Tag).ToArray();
        if (entries.Length == 0) throw new InvalidOperationException("Choose one or more items.");
        return entries;
    }

    private Task Float()
    {
        if (AppWindow.Presenter is not OverlappedPresenter presenter) throw new InvalidOperationException("Floating mode requires a normal window.");
        if (!floating) maximized = presenter.State == OverlappedPresenterState.Maximized;
        if (presenter.State != OverlappedPresenterState.Restored) presenter.Restore();
        double scale = Root.XamlRoot.RasterizationScale;
        if (!floating) { fullSize = AppWindow.Size; fullPosition = AppWindow.Position; }
        floating = !floating;
        presenter.IsAlwaysOnTop = floating;
        presenter.PreferredMinimumWidth = (int)((floating ? 440 : 810) * scale);
        presenter.PreferredMinimumHeight = (int)((floating ? 390 : 540) * scale);
        if (floating) AppWindow.Resize(new SizeInt32((int)(490 * scale), (int)(490 * scale)));
        else
        {
            AppWindow.MoveAndResize(new RectInt32(fullPosition.X, fullPosition.Y, fullSize.Width, fullSize.Height));
            if (maximized) presenter.Maximize();
        }
        Navigation.IsPaneVisible = !floating;
        mainCommands.Visibility = shelfCommands.Visibility = ShowIf(!floating);
        compactCommands.Visibility = ShowIf(floating);
        floatButton.Content = floating ? "Manage" : "Float";
        if (hostIndex != 0) GoTo(0);
        return Task.CompletedTask;
    }

    private async Task<bool> Prompt(string title, FrameworkElement content, string accept, Func<Task>? submit = null)
    {
        if (hostDialog || hostClosing) return false;
        hostDialog = true;
        try
        {
            var validation = Paragraph("");
            var body = new StackPanel { Spacing = 8, Children = { content, validation } };
            var dialog = new ContentDialog
            {
                XamlRoot = Root.XamlRoot, Title = title, Content = new ScrollViewer { Content = body },
                PrimaryButtonText = accept, CloseButtonText = "Cancel", DefaultButton = ContentDialogButton.Close
            };
            if (submit != null)
            {
                dialog.PrimaryButtonClick += async (_, args) =>
                {
                    var wait = args.GetDeferral();
                    try { await submit(); }
                    catch (Exception error) { args.Cancel = true; validation.Text = error.Message; }
                    finally { wait.Complete(); }
                };
            }
            return await dialog.ShowAsync() == ContentDialogResult.Primary;
        }
        finally { hostDialog = false; }
    }

    private async Task NameShelf(bool rename)
    {
        var input = new TextBox { Header = "Shelf name", MaxLength = 40, Text = rename ? shelfName : "" };
        await Prompt(rename ? "Rename shelf" : "Create shelf", input, rename ? "Rename" : "Create",
            () => Change(new { op = rename ? "rename" : "create", name = input.Text }));
    }

    private async Task EditNote()
    {
        var field = new TextBox
        {
            Header = "Session-only · not included in transfers", MaxLength = 2000, AcceptsReturn = true, Text = shelfNote,
            Height = 180, TextWrapping = TextWrapping.Wrap, PlaceholderText = "Leave blank to remove the note"
        };
        long id = shelf;
        await Prompt($"Note · {shelfName}", field, "Save note", () => Change(new { op = "note", id, note = field.Text }));
    }

    private async Task DeleteShelf()
    {
        if (selector.Items.Count < 2) throw new InvalidOperationException("Create another shelf first.");
        if (await ConfirmAsync($"Delete {shelfName}?", "Only the shelf, references, unreviewed links and note are removed. Files remain.", "Delete shelf"))
            await Change(new { op = "delete", id = shelf, confirmed = true });
    }

    private async Task Forget(bool allowAll)
    {
        var chosen = Selection(allowAll);
        long id = shelf;
        string title = items.SelectedItems.Count == 0 ? $"Clear all {chosen.Length} references?" : $"Remove {chosen.Length} references?";
        if (await ConfirmAsync(title, $"Original files, saved clips and the note on {shelfName} are unchanged.", "Remove"))
            await Change(new { op = "forget", id, paths = chosen.Select(i => i.Path), confirmed = true });
    }

    private async Task OpenClips()
    {
        string path = (await CallAsync(new { op = "clips" })).GetString()!;
        if (!await Launcher.LaunchFolderAsync(await StorageFolder.GetFolderFromPathAsync(path)))
            Notify("Could not open the clips folder.", InfoBarSeverity.Warning);
    }
}
