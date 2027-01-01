using System.Runtime.InteropServices;
using System.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly DispatcherTimer targetTimer = new() { Interval = TimeSpan.FromMilliseconds(115) };
    private readonly TextBlock targetName = Label("");
    private readonly TextBlock targetHint = Caption("");
    private Window? targetWindow;
    private bool targetHovered, targetDropping;
    private nint dragHook;
    private WinEventProc? dragCallback;

    private void InstallDropTarget()
    {
        AcceptDrops(Root, false);
        targetTimer.Tick += (_, _) => CheckDrag(false);
    }

    private void AcceptDrops(FrameworkElement surface, bool popup)
    {
        surface.AllowDrop = true;
        surface.DragOver += (_, args) =>
        {
            if (outgoing != null || hostDialog || hostClosing || !Supported(args.DataView) ||
                (args.AllowedOperations & DataPackageOperation.Copy) == 0) return;
            args.AcceptedOperation = DataPackageOperation.Copy;
            args.DragUIOverride.Caption = $"Collect on {shelfName}";
            args.Handled = true;
            if (popup)
            {
                targetHovered = true;
                targetHint.Text = "Release to collect a copy";
            }
        };
        surface.DragLeave += (_, _) =>
        {
            if (!popup) return;
            targetHovered = false;
            targetHint.Text = $"{items.Items.Count} items · Drop to collect";
        };
        surface.Drop += async (_, args) =>
        {
            if (outgoing != null || hostDialog || hostClosing || !Supported(args.DataView) ||
                (args.AllowedOperations & DataPackageOperation.Copy) == 0) return;
            args.Handled = true;
            var wait = args.GetDeferral();
            args.AcceptedOperation = DataPackageOperation.None;
            targetDropping = true;
            try
            {
                await GuardAsync(async () =>
                {
                    await Collect(args.DataView);
                    args.AcceptedOperation = DataPackageOperation.Copy;
                    if (popup && targetWindow != null) await ShowCollected(targetWindow.AppWindow.Position);
                });
            }
            finally
            {
                wait.Complete();
                targetDropping = false;
                HideTarget();
            }
        };
    }

    private async Task ShowCollected(PointInt32 position)
    {
        if (hostClosing) return;
        if (AppWindow.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized } minimized)
            minimized.Restore();
        if (!floating) await Float();
        var area = DisplayArea.GetFromPoint(position, DisplayAreaFallback.Nearest).WorkArea;
        var size = AppWindow.Size;
        AppWindow.Move(new PointInt32(
            Math.Clamp(position.X, area.X, area.X + Math.Max(0, area.Width - size.Width)),
            Math.Clamp(position.Y, area.Y, area.Y + Math.Max(0, area.Height - size.Height))));
        Activate();
    }

    private Window CreateTarget()
    {
        var icon = RustyUi.Inset(new FontIcon { Glyph = "\uE7C3", FontSize = 20 });
        icon.Padding = new Thickness(9);
        icon.VerticalAlignment = VerticalAlignment.Center;
        var row = Row(icon,
            new StackPanel { Spacing = 4, VerticalAlignment = VerticalAlignment.Center, Children = { targetName, targetHint } },
            new FontIcon { Glyph = "\uE710", FontSize = 16 });
        var content = Card(row);
        content.RequestedTheme = Root.ActualTheme;
        Root.ActualThemeChanged += (_, _) => content.RequestedTheme = Root.ActualTheme;
        content.Padding = new Thickness(12, 8, 12, 8);
        content.BorderThickness = new Thickness(2);
        content.BorderBrush = (Brush)Application.Current.Resources["PreviewAccent"];
        AutomationProperties.SetName(content, "Drop to collect a copy on the active shelf");
        AcceptDrops(content, true);
        var window = new Window { Title = "Drop on Shelf", Content = content, ExtendsContentIntoTitleBar = true };
        var presenter = OverlappedPresenter.Create();
        presenter.IsAlwaysOnTop = true;
        presenter.IsResizable = presenter.IsMaximizable = presenter.IsMinimizable = false;
        presenter.SetBorderAndTitleBar(false, false);
        window.AppWindow.SetPresenter(presenter);
        window.AppWindow.IsShownInSwitchers = false;
        window.AppWindow.Closing += (_, args) =>
        {
            if (hostClosing) return;
            args.Cancel = true;
            HideTarget();
        };
        return window;
    }

    private void UpdateDropTarget()
    {
        if (!autoTarget.IsOn || hostClosing)
        {
            StopDropTarget();
            return;
        }
        targetName.Text = shelfName;
        targetHint.Text = $"{items.Items.Count} items · Drop to collect";
        if (targetTimer.IsEnabled) return;
        dragCallback = (_, kind, _, _, _, _, _) =>
        {
            DispatcherQueue.TryEnqueue(() =>
            {
                if (!targetTimer.IsEnabled || hostClosing) return;
                if (kind == DragStarted) CheckDrag(true);
                else if (!targetHovered && !targetDropping) HideTarget();
            });
        };
        dragHook = SetWinEventHook(DragStarted, DragEnded, 0, dragCallback, 0, 0, SkipOwnProcess);
        targetTimer.Start();
    }

    private void HideTarget()
    {
        targetHovered = false;
        if (targetWindow?.AppWindow.IsVisible == true) targetWindow.AppWindow.Hide();
    }

    private void StopDropTarget()
    {
        targetTimer.Stop();
        if (dragHook != 0)
        {
            UnhookWinEvent(dragHook);
            dragHook = 0;
        }
        dragCallback = null;
        HideTarget();
    }

    private void CheckDrag(bool signaled)
    {
        if (targetDropping) return;
        if (hostClosing || hostDialog || hostCheckingClose || outgoing != null || !autoTarget.IsOn)
        {
            HideTarget();
            return;
        }
        try
        {
            if (targetWindow?.AppWindow.IsVisible == true)
            {
                if (GetAsyncKeyState(LeftButton) >= 0)
                {
                    // Give the XAML Drop event a turn after release before hiding the target.
                    if (targetHovered) targetHovered = false;
                    else HideTarget();
                }
                return;
            }
            if (!signaled && !CapturingOleDrag()) return;
            if (GetAsyncKeyState(LeftButton) >= 0 || !GetCursorPos(out var cursor)) return;
            var display = DisplayArea.GetFromPoint(cursor, DisplayAreaFallback.Nearest);
            if (floating && AppWindow.Presenter is OverlappedPresenter { State: not OverlappedPresenterState.Minimized } &&
                DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Nearest).DisplayId.Value == display.DisplayId.Value) return;
            var bounds = display.WorkArea;
            double scale = Root.XamlRoot.RasterizationScale;
            nint monitor = MonitorFromPoint(cursor, 2);
            if (monitor != 0 && GetDpiForMonitor(monitor, 0, out uint dpi, out _) == 0) scale = dpi / 96.0;
            int width = Math.Min((int)(304 * scale), bounds.Width);
            int height = Math.Min((int)(96 * scale), bounds.Height);
            int gap = (int)(24 * scale);
            int left = cursor.X + gap, top = cursor.Y - height / 2;
            if (left + width > bounds.X + bounds.Width) left = cursor.X - gap - width;
            if (left < bounds.X)
            {
                left = cursor.X - width / 2;
                top = cursor.Y + gap + height <= bounds.Y + bounds.Height ? cursor.Y + gap : cursor.Y - gap - height;
            }
            targetWindow ??= CreateTarget();
            targetWindow.AppWindow.MoveAndResize(new RectInt32(
                Math.Clamp(left, bounds.X, bounds.X + bounds.Width - width),
                Math.Clamp(top, bounds.Y, bounds.Y + bounds.Height - height), width, height));
            targetWindow.AppWindow.Show(false);
        }
        catch (Exception error)
        {
            StopDropTarget();
            Notify($"Drop target unavailable. Use Float or paste instead. {error.Message}", InfoBarSeverity.Warning);
        }
    }

    // Some sources use the OLE tracking window without raising a drag-start event.
    private static bool CapturingOleDrag()
    {
        var info = new GuiThreadInfo { Size = (uint)Marshal.SizeOf<GuiThreadInfo>() };
        if (!GetGUIThreadInfo(0, ref info) || info.Capture == 0) return false;
        var name = new StringBuilder(96);
        if (GetClassName(info.Capture, name, name.Capacity) == 0) return false;
        var value = name.ToString();
        return value.Contains("OleDragDrop", StringComparison.OrdinalIgnoreCase) ||
            value.Contains("DragDropTracking", StringComparison.OrdinalIgnoreCase);
    }

    private const uint DragStarted = 0x000E, DragEnded = 0x000F, SkipOwnProcess = 2;
    private const int LeftButton = 1;

    [StructLayout(LayoutKind.Sequential)]
    private struct GuiThreadInfo
    {
        public uint Size, Flags;
        public nint Active, Focus, Capture, MenuOwner, MoveSize, Caret;
        public int Left, Top, Right, Bottom;
    }

    private delegate void WinEventProc(nint hook, uint kind, nint hwnd, int objectId, int childId, uint thread, uint time);

    [DllImport("user32.dll")]
    private static extern nint SetWinEventHook(uint first, uint last, nint module, WinEventProc callback, uint process, uint thread, uint flags);
    [DllImport("user32.dll")]
    private static extern bool UnhookWinEvent(nint hook);
    [DllImport("user32.dll")]
    private static extern bool GetGUIThreadInfo(uint thread, ref GuiThreadInfo info);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int GetClassName(nint hwnd, StringBuilder name, int length);
    [DllImport("user32.dll")]
    private static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")]
    private static extern bool GetCursorPos(out PointInt32 point);
    [DllImport("user32.dll")]
    private static extern nint MonitorFromPoint(PointInt32 point, uint flags);
    [DllImport("shcore.dll")]
    private static extern int GetDpiForMonitor(nint monitor, int type, out uint x, out uint y);

    partial void OnPreviewClosed()
    {
        StopDropTarget();
        targetWindow?.Close();
        targetWindow = null;
    }
}
