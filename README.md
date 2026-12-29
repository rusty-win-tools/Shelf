# Rusty Shelf

![Rusty Shelf](docs/images/banner.svg)

Collect files from several folders, browser images and snippets of text. Drag the whole set into Explorer or an email draft, or save a ZIP. Shelf is a native Windows desktop app, not a sync service.

[Download the latest release](https://github.com/rusty-win-tools/Shelf/releases/latest) · Windows 10/11, x64 and ARM64

## A quick handoff

1. Extract the release and start `Shelf.exe`. Leave it running, even minimized. Begin dragging from another app: a small target appears near the pointer. Drop on it to open a compact, always-on-top shelf. Drag the dotted handle to position it.
2. Add more files or folders from anywhere. Paste copied files, an image or text. Use **+** to make another named shelf. **Ctrl+M** switches between the floating shelf and the full list.
3. Drag the stack to send everything, or select rows to send a subset. Dragging an unselected row sends just that item. **Ctrl+click** or the checkbox toggles a row; **Shift+click** selects a range. Right-click for actions, or double-click to reveal an item in Explorer.
4. Use **Copy** for a Windows file-list clipboard, or **Export ZIP** for one attachment. Right-click a text clip to copy the actual text.

Shelf accepts file paths as separate command-line arguments, including from Rusty Hub. Another invocation forwards its selection to the running shelf. For example, in PowerShell:

```powershell
.\Shelf.exe ".\Project notes.txt" ".\Photos\東京.png"
```

If installed, **Fit** launches `%LOCALAPPDATA%\Rusty\apps\Fit\Fit.exe` or `Fit.exe` beside Shelf, passing individual file paths without a shell. Select files, not folders. Use **Settings → Check again** after installing Fit.

## Shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+M / Ctrl+B | Float or manage / toggle the sidebar |
| Ctrl+N / F2 / Ctrl+Tab | Create, rename or switch shelves |
| Ctrl+O / Ctrl+Shift+O | Add files / folders |
| Ctrl+V / Ctrl+C | Paste / copy files |
| Ctrl+A / Esc | Select all / clear the selection; Esc also cancels a drag |
| Ctrl+Shift+S | Export a new ZIP |
| F5 / Delete | Refresh availability / remove selected references with confirmation |

## Safety, privacy and limits

- **Originals never move or get deleted by Shelf.** File and folder references point to their current contents. Unavailable paths are marked; restore or deselect them before sending. A second copy of the same path is ignored on that shelf. Remove, clear and delete affect only shelf references.
- **Auto-clear is off by default.** It removes only the sent references when Windows OLE reports an accepted **copy** drop. A canceled, rejected or failed drag, clipboard copy, ZIP export or Fit launch never clears the shelf. Acceptance is not proof that a receiving app finished its own work.
- Shelf names and lists last only for this session. Clipboard text and image data become real UTF-8 `.txt` and `.png` files in `%LOCALAPPDATA%\Shelf\Clips`. These remain on disk so other apps can finish reading them. Use **Settings → Open clips folder** to manage them yourself. Appearance, behavior and session lock files are under `%LOCALAPPDATA%\Shelf`.
- ZIP export streams files in the background. It retains folder structure and empty folders, suffixes colliding names, refuses links, junctions and reparse points, and never replaces an existing file. Choose a destination outside the source folders. Cancellation or failure does not publish a partial ZIP. Explorer and email clients handle their own filename conflicts.
- Supported image sources include PNG/JPEG clipboard formats, Windows bitmaps, a virtual browser image file, and inline image data. BMP, PNG, JPEG, GIF and WebP clips become a single PNG frame. Clips are size-limited (64 MiB input; additional image dimension and memory limits apply). If the browser supplies just an HTTPS image link, Shelf asks before contacting that host. Downloads use Windows HTTPS without redirects, cookies or automatic authentication. Other links can be collected as text.
- No clipboard history, uploads or telemetry. The automatic target watches Windows drag and capture signals, not file contents. Some sources do not expose these signals; use **Float shelf** or paste instead. Run both apps at the same privilege level. Destinations must accept standard Windows `CF_HDROP` files. A browser that withholds image data may require **Copy image** or saving a file first.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK (including `rc.exe`). Dependencies include the vendored `pulse_ui`/eframe, `windows` for OLE and WinHTTP, `rfd`, `image`, `zip` and `tempfile`. No separate runtime service is required.

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1
```

Use `.\release.ps1 -Architecture arm64` with the corresponding Rust target and MSVC libraries for ARM64. Tests exercise native OLE data objects, browser image streams, Unicode, selection and handoff rules, ZIP round trips and failure paths without replacing the system clipboard.
