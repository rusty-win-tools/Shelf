using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text.Json;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Win32.SafeHandles;
using Microsoft.Windows.AppLifecycle;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private const string ReceiverKey = "Rusty.Shelf.WinUI.Inputs";
    private AppInstance? receiver;
    private CancellationTokenSource? receiving;
    private Task? listener;

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetNamedPipeServerProcessId(SafePipeHandle pipe, out uint processId);

    private static string PipeName(uint pid) => $"{ReceiverKey}.{pid}";

    private void RegisterReceiver()
    {
        try
        {
            receiver = AppInstance.FindOrRegisterForKey(ReceiverKey);
            if (!receiver.IsCurrent || receiving != null) return;
            receiving = new CancellationTokenSource();
            listener = Listen(receiver.ProcessId, receiving.Token);
        }
        catch (Exception error) when (error is COMException or InvalidOperationException or UnauthorizedAccessException)
        {
            receiver = null;
            Notify($"Using this window only. {error.Message}", InfoBarSeverity.Warning);
        }
    }

    private async Task StopReceiving()
    {
        if (receiving == null) return;
        receiving.Cancel();
        try
        {
            if (listener != null) await listener;
            receiver?.UnregisterKey();
        }
        finally
        {
            receiving.Dispose();
            receiving = null;
            receiver = null;
            listener = null;
        }
    }

    // Keep each path distinct and bounded. A received packet can only offer the
    // normal host review; it cannot change a shelf or displace an earlier offer.
    private async Task Listen(uint pid, CancellationToken closing)
    {
        try
        {
            while (!closing.IsCancellationRequested)
            {
                using var pipe = new NamedPipeServerStream(PipeName(pid), PipeDirection.InOut, 1,
                    PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
                await pipe.WaitForConnectionAsync(closing);
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(closing);
                timeout.CancelAfter(TimeSpan.FromSeconds(5));
                try
                {
                    var inputs = await ShelfOffer.ReadAsync(pipe, timeout.Token);
                    bool accepted = !hostClosing && !hostCheckingClose && !hostReceivingInputs && !hostDialog
                        && !HostInputs.IsOpen && !targetDropping && outgoing == null && LocalInputPaths(inputs);
                    if (accepted)
                    {
                        OfferInputs(inputs);
                        if (AppWindow.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized } minimized)
                            minimized.Restore();
                        Activate();
                    }
                    await pipe.WriteAsync(new byte[] { accepted ? (byte)1 : (byte)0 }, timeout.Token);
                }
                catch (Exception error) when (error is IOException or InvalidDataException or OperationCanceledException or JsonException or ArgumentException)
                {
                    // A disconnected or invalid offer is never retried.
                }
            }
        }
        catch (OperationCanceledException) when (closing.IsCancellationRequested) { }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or COMException)
        {
            Notify($"Offers from another Shelf window are unavailable. {error.Message}", InfoBarSeverity.Warning);
        }
    }

    private async Task<bool> OfferToRunningShelf(long id, string[] inputs)
    {
        if (receiver is not { IsCurrent: false }) return false;
        RegisterReceiver();
        if (receiver is not { IsCurrent: false } other) return false;
        await CallAsync(new { op = "checkInputs", id, paths = inputs, reviewed = true });
        var prompt = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, RequestedTheme = Root.RequestedTheme, Title = "Another Shelf window is open",
            Content = $"Offer these {inputs.Length} paths to the first Shelf preview for review, or add them to {shelfName} here?",
            PrimaryButtonText = "Offer to open window", SecondaryButtonText = "Add here",
            CloseButtonText = "Cancel", DefaultButton = ContentDialogButton.Close
        };
        hostDialog = true;
        ContentDialogResult choice;
        try { choice = await prompt.ShowAsync(); }
        finally { hostDialog = false; }
        if (choice == ContentDialogResult.Secondary) return false;
        if (choice != ContentDialogResult.Primary) return true;
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        using var pipe = new NamedPipeClientStream(".", PipeName(other.ProcessId), PipeDirection.InOut,
            PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        var reply = new byte[1];
        try
        {
            await pipe.ConnectAsync(timeout.Token);
            if (!GetNamedPipeServerProcessId(pipe.SafePipeHandle, out uint pid) || pid != other.ProcessId)
                throw new IOException("The receiving Shelf instance changed.");
            await ShelfOffer.WriteAsync(pipe, inputs, timeout.Token);
            await pipe.ReadExactlyAsync(reply, timeout.Token);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or OperationCanceledException)
        {
            throw new IOException("The other window did not confirm receipt. Review there before retrying or choose Add here.", error);
        }
        if (reply[0] != 1) throw new InvalidOperationException("The open Shelf is busy or has a pending review. Try again or choose Add here.");
        Notify("Review the offered selection in the first Shelf window. This shelf has not changed.");
        return true;
    }
}
