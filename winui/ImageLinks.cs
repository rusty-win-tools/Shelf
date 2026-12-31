using System.Net;
using System.Net.Http;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly Dictionary<long, Queue<Uri>> pendingImages = [];
    private readonly Button imageReview = new() { Visibility = Visibility.Collapsed };
    private CancellationTokenSource? imageDownload;

    private void OfferImage(long id, string address)
    {
        if (!Uri.TryCreate(address, UriKind.Absolute, out var uri) || uri.Scheme != Uri.UriSchemeHttps ||
            uri.UserInfo.Length != 0 || uri.Host.Length == 0 || uri.Fragment.Length != 0)
            throw new InvalidOperationException("Choose an HTTPS image link without account details.");
        if (!pendingImages.TryGetValue(id, out var links)) pendingImages.Add(id, links = new());
        if (links.Count >= 16) throw new InvalidOperationException("Review the pending image links before adding more.");
        links.Enqueue(uri);
        UpdateImageReview();
    }

    private void UpdateImageReview()
    {
        pendingImages.TryGetValue(shelf, out var links);
        imageReview.Visibility = ShowIf(links?.Count > 0);
        imageReview.Content = links?.Count == 1 ? "Review image link…" : $"Review image links ({links?.Count})…";
    }

    private async Task ReviewImage()
    {
        if (hostDialog || hostCheckingClose || hostClosing) return;
        if (transferring) throw new InvalidOperationException("Finish or cancel the current transfer first.");
        long id = shelf;
        if (!pendingImages.TryGetValue(id, out var links) || !links.TryPeek(out var uri)) return;
        var panel = new StackPanel { Spacing = 10, Children =
        {
            Paragraph($"Download will contact {uri.IdnHost} to get this image (up to 64 MiB)."),
            new ScrollViewer { Content = Paragraph(uri.AbsoluteUri), MaxHeight = 150 },
            Paragraph("No redirects, cookies or sign-in. Keep link saves the URL as local text without connecting.")
        } };
        var dialog = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, RequestedTheme = Root.RequestedTheme, Title = $"Image for {shelfName}",
            Content = panel, PrimaryButtonText = "Download", SecondaryButtonText = "Keep link",
            CloseButtonText = "Discard", DefaultButton = ContentDialogButton.Close
        };
        hostDialog = true;
        ContentDialogResult choice;
        try { choice = await dialog.ShowAsync(); }
        finally { hostDialog = false; }
        imageReview.IsEnabled = false;
        try
        {
            if (choice == ContentDialogResult.Primary) await DownloadImage(id, uri);
            else if (choice == ContentDialogResult.Secondary) await Change(new { op = "text", body = uri.AbsoluteUri, id });
            links.Dequeue();
            if (links.Count == 0) pendingImages.Remove(id);
            UpdateImageReview();
            if (choice != ContentDialogResult.None) Notify("Clip saved locally.", InfoBarSeverity.Success);
        }
        finally { imageReview.IsEnabled = true; }
    }

    private async Task DownloadImage(long id, Uri uri)
    {
        if (id != shelf || transferring) throw new InvalidOperationException("Review this link again on its original shelf.");
        using var cancel = new CancellationTokenSource(TimeSpan.FromSeconds(45));
        imageDownload = cancel;
        transferring = true;
        status.Visibility = Visibility.Visible;
        progress.Text = $"Connecting to {uri.IdnHost}…";
        try
        {
            using var client = new HttpClient(new HttpClientHandler
            {
                AllowAutoRedirect = false, UseCookies = false, UseDefaultCredentials = false, PreAuthenticate = false
            });
            using var response = await client.GetAsync(uri, HttpCompletionOption.ResponseHeadersRead, cancel.Token);
            if (response.StatusCode != HttpStatusCode.OK)
                throw new IOException($"Image host returned HTTP {(int)response.StatusCode}. Try Copy image or Keep link.");
            const int limit = 64 << 20;
            if (response.Content.Headers.ContentLength is <= 0 or > limit)
                throw new IOException("Image must be between 1 byte and 64 MiB.");
            using var stream = await response.Content.ReadAsStreamAsync(cancel.Token);
            using var data = new MemoryStream();
            byte[] buffer = new byte[65536];
            int count;
            while ((count = await stream.ReadAsync(buffer, cancel.Token)) != 0)
            {
                if (data.Length + count > limit) throw new IOException("Image exceeds 64 MiB.");
                data.Write(buffer, 0, count);
                progress.Text = $"Downloaded {data.Length:N0} bytes";
            }
            cancel.Token.ThrowIfCancellationRequested();
            if (data.Length == 0) throw new IOException("The server returned an empty image.");
            stopTransfer.IsEnabled = false;
            progress.Text = "Checking image…";
            var body = Convert.ToBase64String(data.GetBuffer(), 0, (int)data.Length);
            await Change(new { op = "image", body, id });
        }
        catch (OperationCanceledException error) when (cancel.IsCancellationRequested)
        {
            throw new IOException("Download canceled or timed out. The link is still ready for review.", error);
        }
        finally
        {
            status.Visibility = Visibility.Collapsed;
            stopTransfer.IsEnabled = true;
            transferring = false;
            imageDownload = null;
        }
    }
}
