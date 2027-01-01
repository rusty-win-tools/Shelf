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
    private readonly ComboBox selector = new() { HorizontalAlignment = HorizontalAlignment.Stretch };
    private readonly TextBlock note = Caption("");
    private readonly Border empty = RustyUi.Empty("\uE7C3", "Drop files, folders, pictures or text here",
        "Paste with Ctrl+V or add local items. Drag the stack to send a copy without moving the originals.");
    private readonly Border listCard = new() { Style = StyleFor("Card"), Padding = new Thickness(6) };
    private readonly Border stack = new() { Style = StyleFor("Inset"), Padding = new Thickness(12, 8, 12, 8) };
    private readonly TextBlock summary = Heading("");
    private readonly TextBlock sizeSummary = Caption("");
    private readonly TextBlock progress = RustyUi.Cell("", muted: true);
    private readonly ProgressBar loading = new() { IsIndeterminate = true, Visibility = Visibility.Collapsed };
    private readonly ToggleSwitch autoClear = new(), autoTarget = new(), saveRecent = new();
    private readonly ListView recentList = new() { SelectionMode = ListViewSelectionMode.None, MaxHeight = 240 };
    private readonly TextBlock noRecent = Caption("No completed transfers yet.");
    private readonly TextBlock activeName = Heading("");
    private readonly List<string> recent = [];
    private readonly StackPanel status = new() { Spacing = 6, Visibility = Visibility.Collapsed };
    private readonly Button stopTransfer = new() { Content = "Cancel" };
    private readonly Button floatButton = new() { Content = "Float" };
    private readonly TextBlock fitStatus = Paragraph("");
    private readonly Button fitAction = new() { Content = "Open with Fit…", Visibility = Visibility.Collapsed };
    private readonly Button zipReveal = new() { Content = "Show last ZIP", Visibility = Visibility.Collapsed };
    private readonly Button compactCommands = IconButton("\uE712", "More shelf actions");
    private readonly Button removeButton = new();
    private readonly Dictionary<long, HashSet<string>> selections = [];
    private readonly Panel mainCommands = RustyUi.Toolbar();
    private readonly Panel shelfCommands = RustyUi.Toolbar();
    private readonly Panel sendCommands = RustyUi.Toolbar();
    private readonly Panel extraCommands = RustyUi.Toolbar();
    private readonly Panel floatingCollect = RustyUi.Toolbar();
    private long shelf;
    private string shelfName = "", shelfNote = "";
    private bool dirty, updating, transferring, floating;
    private int pendingChanges;
    private SizeInt32 fullSize;
    private PointInt32 fullPosition;
    private bool maximized;
    private DragBatch? outgoing;

    private static TextBlock Paragraph(string text) => new() { Text = text, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap };

    private static StackPanel Section(params FrameworkElement[] controls)
    {
        var panel = new StackPanel { Spacing = 8 };
        foreach (var item in controls) panel.Children.Add(item);
        return panel;
    }

    private static Grid WithAction(FrameworkElement field, FrameworkElement action)
    {
        var line = RustyUi.Cells((field, 1), (action, 1));
        line.ColumnDefinitions[1].Width = GridLength.Auto;
        return line;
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
        selector.SelectionChanged += async (_, _) =>
        {
            if (!updating && selector.SelectedItem is ComboBoxItem { Tag: long id } && id != shelf)
                await GuardAsync(() => Change(new { op = "switch", id }));
        };
        AddPage("Shelf", "\uE8B7", BuildShelf(), Refresh, mainCommands);
        AddPage("Settings", "\uE713", Settings());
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

    private ScrollViewer BuildShelf()
    {
        mainCommands.Children.Add(ActionButton("Add files", PickFiles, true));
        mainCommands.Children.Add(ActionButton("Add folders", PickFolder));
        mainCommands.Children.Add(ActionButton("Paste", Paste));
        mainCommands.Children.Add(ActionButton("Text clip…", NewText));
        floatButton.Click += async (_, _) => await GuardAsync(Float);
        ToolTipService.SetToolTip(floatButton, "Toggle floating shelf (Ctrl+M)");
        compactCommands.Flyout = CompactMenu();
        compactCommands.Visibility = Visibility.Collapsed;
        shelfCommands.Children.Add(ActionButton("New shelf", () => NameShelf(false)));
        shelfCommands.Children.Add(ActionButton("Rename", () => NameShelf(true)));
        var switcher = WithAction(selector, RustyUi.Toolbar(shelfCommands, ActionButton("Note…", EditNote), compactCommands, floatButton));
        summary.FontSize = 14;
        var scope = Section(summary, sizeSummary);
        scope.Spacing = 2;
        stack.Child = Row(new FontIcon { Glyph = "\uE7C3" }, scope, RustyUi.Cell("Drag to copy", muted: true));
        HookDrag(stack, null);
        imageReview.Click += async (_, _) => await GuardAsync(ReviewImage);
        var header = Section(switcher, note, stack, imageReview);

        loading.VerticalAlignment = VerticalAlignment.Top;
        listCard.Child = items;
        items.Header = ReferenceHeader();
        empty.IsHitTestVisible = false;
        items.SelectionChanged += (_, _) =>
        {
            if (updating) return;
            selections[shelf] = items.SelectedItems.Cast<ListViewItem>().Select(x => ((Entry)x.Tag).Path).ToHashSet();
            Summary();
        };
        removeButton.Click += async (_, _) => await GuardAsync(() => Forget(true));
        fitAction.Click += async (_, _) => await GuardAsync(OpenFit);
        zipReveal.Click += async (_, _) => await GuardAsync(ShowZip);
        sendCommands.Children.Add(ActionButton("Copy files", CopyFiles, true));
        sendCommands.Children.Add(ActionButton("Copy to folder…", () => Transfer(false)));
        sendCommands.Children.Add(ActionButton("Export ZIP…", () => Transfer(true)));
        extraCommands.Children.Add(zipReveal);
        extraCommands.Children.Add(fitAction);
        extraCommands.Children.Add(removeButton);
        var refresh = IconButton("\uE72C", "Refresh availability (F5)");
        refresh.Click += async (_, _) => await GuardAsync(Refresh);
        extraCommands.Children.Add(refresh);
        floatingCollect.Children.Add(ActionButton("Add files", PickFiles));
        floatingCollect.Children.Add(ActionButton("Paste", Paste));
        floatingCollect.Children.Add(ActionButton("Text clip…", NewText));
        stopTransfer.Click += async (_, _) => await GuardAsync(Cancel);
        status.Children.Add(Row(new ProgressRing { Width = 20, Height = 20, IsActive = true }, progress, stopTransfer));
        var footer = Section(status, RustyUi.Toolbar(sendCommands, extraCommands, floatingCollect));
        var references = new Grid { Children = { listCard, empty, loading } };
        var grid = new Grid { RowSpacing = 8, Children = { header, references, footer } };
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition());
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRow(references, 1);
        Grid.SetRow(footer, 2);
        var viewport = new ScrollViewer { Content = grid };
        void Fit() => grid.Height = Math.Max(viewport.ActualHeight, header.ActualHeight + footer.ActualHeight + 146);
        viewport.SizeChanged += (_, _) => Fit();
        header.SizeChanged += (_, _) => Fit();
        footer.SizeChanged += (_, _) => Fit();
        Summary();
        return viewport;
    }

    private ScrollViewer Settings()
    {
        static Grid Setting(string name, ToggleSwitch toggle)
        {
            var heading = Heading(name);
            heading.TextWrapping = TextWrapping.Wrap;
            toggle.MinWidth = 0;
            AutomationProperties.SetName(toggle, name);
            return WithAction(heading, toggle);
        }
        var target = Card(Section(Setting("Floating drop target", autoTarget),
            Paragraph("Show a target near the pointer while Shelf is running, even when minimized. Drop to open the floating shelf. Only dropped data is read. Some apps don’t publish drag signals.")));
        var sending = Card(Section(Setting("Clear after a copy drop", autoClear),
            Paragraph("Remove sent references only after a successful Windows copy drop. Clipboard, ZIP and folder copies never clear the shelf. Originals are never moved or deleted.")));
        var fit = Card(Section(Heading("Rusty Fit"), fitStatus, ActionButton("Check again", () => Change(new { op = "checkFit" }))));
        var destinations = Card(Section(Setting("Remember destinations", saveRecent),
            Paragraph("Keep destination suggestions between sessions."), recentList, noRecent, ActionButton("Clear suggestions", ClearRecent)));
        var clips = Card(Section(Heading("Local clips"),
            Paragraph("Pasted pictures and text are saved as PNG and UTF-8 files. They remain after closing so recipients can finish reading. Review HTTPS image links before choosing Download or Keep link. No automatic downloads."),
            ActionButton("Open clips folder", OpenClips)));
        var manage = Card(Section(activeName,
            Paragraph("Names, notes and references last for this session only. Notes are not sent with the stack. A second Shelf window can offer a reviewed selection to the first window for approval."),
            ActionButton("Delete active shelf…", DeleteShelf)));
        return new ScrollViewer { Content = RustyUi.Pair(Section(target, sending, fit), Section(destinations, clips, manage), 680) };
    }

    private MenuFlyout CompactMenu()
    {
        var menu = new MenuFlyout();
        MenuFlyoutItem Add(string label, Func<Task> action)
        {
            var item = new MenuFlyoutItem { Text = label };
            item.Click += async (_, _) => await GuardAsync(action);
            menu.Items.Add(item);
            return item;
        }
        Add("Add files…", PickFiles);
        Add("Add folders…", PickFolder);
        Add("Paste", Paste);
        Add("Text clip…", NewText);
        menu.Items.Add(new MenuFlyoutSeparator());
        Add("New shelf…", () => NameShelf(false));
        Add("Rename shelf…", () => NameShelf(true));
        Add("Shelf note…", EditNote);
        menu.Items.Add(new MenuFlyoutSeparator());
        var copy = Add("Copy to folder…", () => Transfer(false));
        var zip = Add("Export ZIP…", () => Transfer(true));
        var reveal = Add("Show last ZIP", ShowZip);
        var fit = Add("Open with Fit…", OpenFit);
        var remove = Add("Remove items…", () => Forget(true));
        Add("Refresh availability", Refresh);
        Add("Manage shelves", Float);
        menu.Opening += (_, _) =>
        {
            copy.IsEnabled = zip.IsEnabled = remove.IsEnabled = items.Items.Count > 0;
            remove.Text = removeButton.Content.ToString();
            reveal.Visibility = zipReveal.Visibility;
            fit.Visibility = fitAction.Visibility;
            fit.IsEnabled = fitAction.IsEnabled;
        };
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
            activeName.Text = $"Active shelf · {shelfName}";
            ToolTipService.SetToolTip(activeName, shelfName);
            ToolTipService.SetToolTip(selector, shelfName);
            note.Text = shelfNote.Split('\r', '\n')[0];
            note.Visibility = ShowIf(shelfNote.Length > 0);
            ToolTipService.SetToolTip(note, shelfNote);
            selector.Items.Clear();
            foreach (var data in state.GetProperty("shelves").EnumerateArray())
            {
                long id = data.GetProperty("id").GetInt64();
                var choice = new ComboBoxItem { Tag = id, Content = $"{data.GetProperty("name")}  ·  {data.GetProperty("count")}" };
                ToolTipService.SetToolTip(choice, choice.Content);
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
            fitStatus.Text = fit == null ? "Fit not found. Install it in its standard location or place Fit.exe beside Shelf." :
                $"Use Open with Fit to send a reviewed selection of individual files.\n{fit}";
            UpdateZip(state);
            items.Items.Clear();
            foreach (var row in state.GetProperty("items").EnumerateArray()) items.Items.Add(Item(row));
            if (selections.TryGetValue(shelf, out var marks))
                foreach (ListViewItem item in items.Items)
                    if (marks.Contains(((Entry)item.Tag).Path)) items.SelectedItems.Add(item);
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
        static Grid Destination(string path, string total, bool header = false)
        {
            var row = RustyUi.Cells((RustyUi.Cell(path, muted: header), 1), (RustyUi.Cell(total, numeric: true, muted: header), 1));
            row.ColumnDefinitions[1].Width = new GridLength(82);
            row.Padding = new Thickness(4, 5, 12, 5);
            return row;
        }
        recent.Clear();
        recentList.Items.Clear();
        recentList.Header = Destination("Destination", "Completed", true);
        foreach (var row in data.EnumerateArray())
        {
            string path = row[0].GetString()!;
            recent.Add(path);
            string total = row[1].GetUInt64().ToString("N0");
            var item = new ListViewItem { Style = StyleFor("ResultItem"), Padding = new Thickness(0), Content = Destination(path, total) };
            AutomationProperties.SetName(item, $"{path}, {total} completed transfers");
            ToolTipService.SetToolTip(item, path);
            recentList.Items.Add(item);
        }
        recentList.Visibility = ShowIf(recent.Count > 0);
        noRecent.Visibility = ShowIf(recent.Count == 0);
    }

    private void Summary()
    {
        int selected = items.SelectedItems.Count;
        var entries = (selected == 0 ? items.Items.Cast<ListViewItem>() : items.SelectedItems.Cast<ListViewItem>()).Select(x => (Entry)x.Tag).ToArray();
        int unavailable = entries.Count(x => x.Error != null);
        string scope = selected == 0 ? $"Entire stack · {items.Items.Count:N0} items" : $"{selected:N0} of {items.Items.Count:N0} selected";
        summary.Text = unavailable > 0 ? $"{scope} · {unavailable:N0} unavailable" : scope;
        decimal bytes = entries.Where(x => !x.Folder && x.Error == null).Sum(x => (decimal)x.Bytes);
        sizeSummary.Text = $"{entries.Count(x => x.Folder):N0} folders · {bytes:N0} bytes in files";
        string description = $"{summary.Text}\n{sizeSummary.Text} (excluding folder contents)";
        ToolTipService.SetToolTip(stack, description);
        AutomationProperties.SetName(stack, $"Drag to send a copy. {description}");
        bool any = entries.Length > 0;
        stack.Visibility = listCard.Visibility = sendCommands.Visibility = ShowIf(any);
        empty.Visibility = ShowIf(!any);
        floatingCollect.Visibility = ShowIf(floating && !any);
        removeButton.Content = selected == 0 ? "Clear shelf…" : "Remove selected…";
        removeButton.Visibility = ShowIf(any);
        fitAction.IsEnabled = any && entries.All(x => !x.Folder && x.Error == null);
    }

    private static Grid ReferenceHeader() => ReferenceLine(new Grid(), RustyUi.Cell("Reference", muted: true),
        "Kind", "Size", new Grid(), true);

    private static Grid ReferenceLine(FrameworkElement visual, FrameworkElement title, string kind, string size,
        FrameworkElement mark, bool header = false)
    {
        var type = RustyUi.Cell(kind, muted: true);
        var amount = RustyUi.Cell(size, numeric: true, muted: header);
        var row = RustyUi.Cells((visual, 1), (title, 3.5), (type, 1), (amount, 1.45), (mark, 1));
        row.ColumnDefinitions[0].Width = new GridLength(44);
        row.ColumnDefinitions[^1].Width = new GridLength(30);
        row.Padding = new Thickness(6, 5, 8, 5);
        row.SizeChanged += (_, e) =>
        {
            bool narrow = e.NewSize.Width < 535;
            type.Visibility = ShowIf(!narrow);
            Grid.SetColumnSpan(title, narrow ? 2 : 1);
            row.ColumnDefinitions[3].Width = narrow ? new GridLength(98) : new GridLength(1.45, GridUnitType.Star);
            amount.Text = narrow && size == "—" ? kind : size;
        };
        return row;
    }

    private ListViewItem Item(JsonElement row)
    {
        var item = new Entry(row.GetProperty("path").GetString()!, row.GetProperty("kind").GetString()!,
            row.GetProperty("folder").GetBoolean(), row.GetProperty("bytes").GetUInt64(), row.GetProperty("error").GetString());
        string hint = row.GetProperty("hint").GetString()!;
        string name = Path.GetFileName(item.Path);
        var title = RustyUi.Cell(name.Length > 0 ? name : item.Path);
        title.FontWeight = Microsoft.UI.Text.FontWeights.SemiBold;
        var content = new StackPanel { Spacing = 3, VerticalAlignment = VerticalAlignment.Center, Children =
        {
            title, Caption(item.Error ?? (hint.Length > 0 ? hint : item.Path))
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
        string kind = item.Error != null ? "Unavailable" : item.Folder ? "Folder" :
            item.Kind switch { "Text" => "Text clip", "Image" => "Image clip", _ => "File" };
        string size = item.Error != null || item.Folder ? "—" : $"{item.Bytes:N0} B";
        var mark = new CheckBox { MinWidth = 0, Padding = new Thickness(0) };
        var control = new ListViewItem
        {
            Content = ReferenceLine(icon, content, kind, size, mark), Tag = item,
            Style = StyleFor("ResultItem"), Padding = new Thickness(0)
        };
        AutomationProperties.SetName(mark, $"Select {title.Text}");
        mark.SetBinding(CheckBox.IsCheckedProperty, new Binding
        {
            Source = control, Path = new PropertyPath(nameof(ListViewItem.IsSelected)), Mode = BindingMode.TwoWay
        });
        AutomationProperties.SetName(control, $"{title.Text} · {kind} · {item.Error ?? size}");
        ToolTipService.SetToolTip(control, item.Error == null ? item.Path : $"{item.Path}\n{item.Error}");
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
        mainCommands.Visibility = shelfCommands.Visibility = extraCommands.Visibility = ShowIf(!floating);
        compactCommands.Visibility = ShowIf(floating);
        floatButton.Content = floating ? "Manage" : "Float";
        items.Header = floating ? null : ReferenceHeader();
        Summary();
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
                XamlRoot = Root.XamlRoot, RequestedTheme = Root.RequestedTheme, Title = title, Content = new ScrollViewer { Content = body },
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
