using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.Storage.Streams;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private async Task PickFiles()
    {
        long id = shelf;
        var picker = new FileOpenPicker();
        WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
        picker.FileTypeFilter.Add("*");
        var chosen = await picker.PickMultipleFilesAsync();
        if (chosen.Count > 0) await AddPaths(id, chosen.Select(x => x.Path));
    }

    private async Task PickFolder()
    {
        long id = shelf;
        var picker = new Microsoft.Windows.Storage.Pickers.FolderPicker(AppWindow.Id);
        var chosen = await picker.PickMultipleFoldersAsync();
        if (chosen.Count > 0) await AddPaths(id, chosen.Select(x => x.Path));
    }

    private async Task ReceiveInputs(string[] inputs)
    {
        if (shelf == 0) await Refresh();
        long id = shelf;
        if (!await OfferToRunningShelf(id, inputs)) await AddPaths(id, inputs, true);
    }

    private async Task AddPaths(long id, IEnumerable<string> paths, bool reviewed = false)
    {
        int previous = items.Items.Count;
        await Change(new { op = "add", id, paths = paths.Take(1025).ToArray(), reviewed });
        if (hostIndex != 0) GoTo(0);
        int added = items.Items.Count - previous;
        Notify(added > 0 ? $"Added {added} to {shelfName}." : "Already on this shelf. Availability refreshed.");
    }

    private async Task NewText()
    {
        var input = new TextBox
        {
            Header = "Saved in the local clips folder as UTF-8 text", AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap, Height = 190
        };
        long id = shelf;
        await Prompt("Add text clip", input, "Save clip", () => Change(new { op = "text", id, body = input.Text }));
    }

    private static readonly string[] imageFormats = ["PNG", "image/png", "JFIF", "image/jpeg", "DeviceIndependentBitmap", "DIB", "DIBV5"];

    private static bool Supported(DataPackageView data) => data.Contains(StandardDataFormats.StorageItems)
        || data.Contains(StandardDataFormats.Bitmap) || data.Contains(StandardDataFormats.Text) || data.Contains(StandardDataFormats.WebLink)
        || data.Contains(StandardDataFormats.Html) || imageFormats.Any(data.Contains);

    private Task Paste() => Collect(Clipboard.GetContent());

    private async Task Collect(DataPackageView data)
    {
        pendingChanges++;
        try { await CollectData(data); }
        finally { if (--pendingChanges == 0) loading.Visibility = Visibility.Collapsed; }
    }

    private async Task CollectData(DataPackageView data)
    {
        long id = shelf;
        if (data.Contains(StandardDataFormats.StorageItems))
        {
            var files = await data.GetStorageItemsAsync();
            if (files.Count == 1 && files[0] is StorageFile { Path.Length: 0 } virtualFile &&
                virtualFile.FileType.ToLowerInvariant() is ".png" or ".jpg" or ".jpeg" or ".bmp" or ".gif" or ".webp")
            {
                using var stream = await virtualFile.OpenReadAsync();
                await ImageClip(id, stream, false);
            }
            else
            {
                await AddPaths(id, files.Select(i => i.Path));
                return;
            }
        }
        else if (data.Contains(StandardDataFormats.Bitmap))
        {
            var reference = await data.GetBitmapAsync();
            using var stream = await reference.OpenReadAsync();
            await ImageClip(id, stream, false);
        }
        else if (imageFormats.FirstOrDefault(data.Contains) is { } format)
        {
            object payload = await data.GetDataAsync(format);
            bool dib = format is "DeviceIndependentBitmap" or "DIB" or "DIBV5";
            if (payload is IBuffer buffer)
            {
                if (buffer.Length is 0 or > 67108864) throw new InvalidOperationException("Image must be between 1 byte and 64 MiB.");
                var bytes = new byte[(int)buffer.Length];
                using var reader = DataReader.FromBuffer(buffer);
                reader.ReadBytes(bytes);
                await Change(new { op = "image", body = Convert.ToBase64String(bytes), id, dib });
            }
            else
            {
                using IRandomAccessStream stream = payload switch
                {
                    IRandomAccessStreamReference reference => await reference.OpenReadAsync(),
                    IRandomAccessStream raw => raw,
                    _ => throw new InvalidOperationException("This source did not supply a readable image. Try Copy image.")
                };
                await ImageClip(id, stream, dib);
            }
        }
        else if (data.Contains(StandardDataFormats.Text) || data.Contains(StandardDataFormats.WebLink) || data.Contains(StandardDataFormats.Html))
        {
            string body = data.Contains(StandardDataFormats.Text) ? await data.GetTextAsync() :
                data.Contains(StandardDataFormats.WebLink) ? (await data.GetWebLinkAsync()).AbsoluteUri : "";
            string html = data.Contains(StandardDataFormats.Html) ? await data.GetHtmlFormatAsync() : "";
            if (html.Length > 67108864 || body.Length > 89478616) throw new InvalidOperationException("Clip exceeds 64 MiB.");
            var result = await CallAsync(new { op = "browser", body, html, id });
            if (result.TryGetProperty("reviewImage", out var image))
            {
                OfferImage(id, image.GetString()!);
                if (hostIndex != 0) GoTo(0);
                return;
            }
            Render(result);
        }
        else throw new InvalidOperationException("Paste files, a bitmap or text.");
        if (hostIndex != 0) GoTo(0);
        Notify("Clip saved locally. It remains available after closing.");
    }

    private async Task ImageClip(long id, IRandomAccessStream stream, bool dib)
    {
        if (stream.Size is 0 or > 67108864) throw new InvalidOperationException("Image must be between 1 byte and 64 MiB.");
        var bytes = new byte[(int)stream.Size];
        using var reader = new DataReader(stream.GetInputStreamAt(0));
        if (await reader.LoadAsync((uint)bytes.Length) != bytes.Length) throw new InvalidOperationException("Image stream ended early.");
        reader.ReadBytes(bytes);
        await Change(new { op = "image", body = Convert.ToBase64String(bytes), id, dib });
    }

    private async Task<IStorageItem[]> Resolve(DragBatch batch)
    {
        await CallAsync(new { op = "check", id = batch.Id, paths = batch.Items.Select(x => x.Path) });
        var files = new List<IStorageItem>();
        foreach (var entry in batch.Items)
        {
            if (entry.Folder) files.Add(await StorageFolder.GetFolderFromPathAsync(entry.Path));
            else files.Add(await StorageFile.GetFileFromPathAsync(entry.Path));
        }
        return files.ToArray();
    }

    private async Task CopyFiles()
    {
        var files = await Resolve(new(shelf, Selection()));
        var data = new DataPackage { RequestedOperation = DataPackageOperation.Copy };
        data.SetStorageItems(files, true);
        Clipboard.SetContent(data);
        Clipboard.Flush();
        Notify($"Copied {files.Length} file references to the Windows clipboard.");
    }

    private async Task CopyText(Entry item)
    {
        var value = await CallAsync(new { op = "clipText", path = item.Path });
        var data = new DataPackage();
        data.SetText(value.GetString()!);
        Clipboard.SetContent(data);
        Clipboard.Flush();
        Notify("Text copied.");
    }

    private async Task Reveal(Entry item)
    {
        var file = (await Resolve(new(shelf, [item])))[0];
        await RevealStorage(file);
    }

    private void UpdateZip(JsonElement state)
    {
        var path = state.GetProperty("lastZip").GetString();
        zipReveal.Visibility = ShowIf(path != null);
        ToolTipService.SetToolTip(zipReveal, path);
    }

    private async Task ShowZip()
    {
        string path = (await CallAsync(new { op = "lastZip" })).GetString()!;
        await RevealStorage(await StorageFile.GetFileFromPathAsync(path));
    }

    private async Task RevealStorage(IStorageItem file)
    {
        bool shown;
        if (file is StorageFolder folder) shown = await Launcher.LaunchFolderAsync(folder);
        else
        {
            var options = new FolderLauncherOptions();
            options.ItemsToSelect.Add(file);
            shown = await Launcher.LaunchFolderAsync(await ((StorageFile)file).GetParentAsync(), options);
        }
        if (!shown) Notify("Explorer could not open this location.", InfoBarSeverity.Warning);
    }

    private async Task OpenFit()
    {
        long id = shelf;
        var selected = Selection().Select(item => item.Path).ToArray();
        var review = await CallAsync(new { op = "reviewFit", id, paths = selected });
        string exe = review.GetProperty("exe").GetString()!;
        var paths = review.GetProperty("paths").Deserialize<string[]>()!;
        var panel = Section(Paragraph("Only continue if you trust this local installation:"), RustyUi.Inset(Paragraph(exe)),
            Heading($"{paths.Length:N0} individual files"), ReviewPaths(paths),
            Paragraph("Fit will receive these file paths. Nothing is removed from the shelf."));
        if (!await Prompt("Open with Rusty Fit?", panel, "Open Fit")) return;
        await CallAsync(new { op = "openFit", id, paths, exe, confirmed = true });
        Notify("Sent to Fit. Shelf unchanged.");
    }

    private void HookDrag(FrameworkElement element, Entry? row)
    {
        element.CanDrag = true;
        element.DragStarting += async (_, args) =>
        {
            if (outgoing != null || hostClosing || hostDialog) { args.Cancel = true; return; }
            var wait = args.GetDeferral();
            try
            {
                var chosen = row != null && element is ListViewItem { IsSelected: false } ? [row] : Selection();
                outgoing = new(shelf, chosen);
                var files = await Resolve(outgoing);
                args.AllowedOperations = DataPackageOperation.Copy;
                args.Data.RequestedOperation = DataPackageOperation.Copy;
                args.Data.SetStorageItems(files, true);
            }
            catch (Exception error)
            {
                outgoing = null;
                args.Cancel = true;
                Notify(error.Message, InfoBarSeverity.Error);
            }
            finally { wait.Complete(); }
        };
        element.DropCompleted += async (_, args) =>
        {
            var sent = outgoing;
            outgoing = null;
            if (sent == null || args.DropResult != DataPackageOperation.Copy || !autoClear.IsOn) return;
            await GuardAsync(() => Change(new { op = "dropped", id = sent.Id, paths = sent.Items.Select(x => x.Path), accepted = true }));
        };
    }

    private static Border ReviewPaths(string[] paths)
    {
        var scroll = new ScrollViewer { Content = Paragraph(string.Join(Environment.NewLine, paths)), MaxHeight = 125 };
        AutomationProperties.SetName(scroll, "Source paths");
        return RustyUi.Inset(scroll);
    }

    private async Task Transfer(bool zip)
    {
        if (transferring) throw new InvalidOperationException("A transfer is already running.");
        var chosen = Selection();
        long id = shelf;
        var paths = chosen.Select(x => x.Path).ToArray();
        var destination = new TextBox { Header = "Destination folder", IsReadOnly = true, PlaceholderText = "Browse or select a recent folder" };
        var browse = ActionButton("Browse…", async () =>
        {
            if (await OpenFolderAsync() is { } folder) destination.Text = folder;
        });
        browse.VerticalAlignment = VerticalAlignment.Bottom;
        destination.TextChanged += (_, _) => ToolTipService.SetToolTip(destination, destination.Text);
        var name = new TextBox { Header = "New archive name", Text = "Shelf.zip" };
        var count = Caption($"{chosen.Count(item => item.Folder):N0} folders · {chosen.Where(item => !item.Folder).Sum(item => (decimal)item.Bytes):N0} bytes excluding folder contents");
        count.TextWrapping = TextWrapping.Wrap;
        var panel = Section(Heading($"Review {paths.Length:N0} source items"), count, ReviewPaths(paths), WithAction(destination, browse));
        if (recent.Count > 0)
        {
            var suggestions = new ComboBox { ItemsSource = recent.ToArray(), PlaceholderText = "Recent destinations", HorizontalAlignment = HorizontalAlignment.Stretch };
            AutomationProperties.SetName(suggestions, "Recent destinations");
            suggestions.SelectionChanged += (_, _) => { if (suggestions.SelectedItem is string path) destination.Text = path; };
            panel.Children.Add(suggestions);
        }
        if (zip) panel.Children.Add(name);
        panel.Children.Add(Paragraph(zip
            ? "Creates one new ZIP outside source folders. An existing name stops the export."
            : "Creates new copies, including folder contents. Existing names get numbers; folders are never merged. Originals stay in place."));
        async Task Start()
        {
            if (string.IsNullOrWhiteSpace(destination.Text)) throw new InvalidOperationException("Choose an existing destination folder.");
            await CallAsync(new { op = zip ? "zip" : "copy", id, paths, folder = destination.Text, name = name.Text, confirmed = true });
        }
        if (!await Prompt(zip ? "Export ZIP" : "Copy to folder", panel, zip ? "Create ZIP" : "Copy here", Start)) return;
        transferring = true;
        status.Visibility = Visibility.Visible;
        progress.Text = "Checking items…";
        try
        {
            while (true)
            {
                var step = await CallAsync(new { op = "poll" });
                if (step.GetProperty("done").GetBoolean())
                {
                    Recent(step.GetProperty("recent"));
                    UpdateZip(step);
                    if (step.GetProperty("warning").GetString() is { } warning) Notify(warning, InfoBarSeverity.Warning);
                    else Notify(zip ? "ZIP created." : "Copies published. Shelf unchanged.", InfoBarSeverity.Success);
                    break;
                }
                progress.Text = $"{step.GetProperty("entries")} entries · {step.GetProperty("bytes").GetUInt64():N0} bytes";
                await Task.Delay(180);
            }
        }
        finally
        {
            status.Visibility = Visibility.Collapsed;
            transferring = false;
        }
    }

    private async Task Cancel()
    {
        if (imageDownload != null)
        {
            imageDownload.Cancel();
            progress.Text = "Canceling download…";
            return;
        }
        await CallAsync(new { op = "cancel" });
        progress.Text = "Stopping at the next safe point…";
    }
}
