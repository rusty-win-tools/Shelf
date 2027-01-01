<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Shelf: Collect and drag files, pictures and text between applications"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Shelf</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Shelf/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Shelf/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Shelf/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Shelf/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#a-quick-handoff">A quick handoff</a> &middot; <a href="#shortcuts">Shortcuts</a> &middot; <a href="#safety-privacy-and-limits">Privacy</a> &middot; <a href="#build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Shelf/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Collect files from several folders, browser images and snippets of text. Drag the whole set into Explorer or an email draft, or save a ZIP. Shelf is a native Windows desktop app, not a sync service.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Shelf/releases/latest/download/Shelf-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Shelf/releases/latest/download/Shelf-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Shelf/releases/latest/download/Shelf-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Shelf/releases/latest/download/Shelf-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Shelf** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Shelf.exe`. Keep `rusty-shelf-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Shelf.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Shelf-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Shelf/releases/latest/download/SHA256SUMS.txt) from the same release.

Requires Windows 10 or 11.

## A quick handoff

1. Extract the release and start `Shelf.exe`. Leave it running, even minimized. Begin dragging from another app: a small target appears near the pointer. Drop on it to open a compact, always-on-top shelf. Drag the dotted handle to position it.
2. Add more files or folders from anywhere. Paste copied files, an image or text. Use **+** to make another named shelf. **Ctrl+M** switches between the floating shelf and the full list.
3. Drag the stack to send everything, or select rows to send a subset. Dragging an unselected row sends just that item. **Ctrl+click** or the checkbox toggles a row; **Shift+click** selects a range. Right-click for actions, or double-click to reveal an item in Explorer.
4. Use **Copy** for a Windows file-list clipboard, or **Export ZIP** for one attachment. Right-click a text clip to copy the actual text.

Shelf accepts file paths as separate command-line arguments, including from Rusty Hub. Another invocation forwards its selection to the running shelf. For example, in PowerShell:

```powershell
.\Shelf.exe ".\Project notes.txt" ".\Photos\東京.png"
```

**Fit** looks for the WinUI Hub copy under `%LOCALAPPDATA%\Rusty\Hub.WinUI\Rusty\apps`, a neighboring Hub install, the classic Hub copy, or `Fit.exe` beside Shelf. It passes individual file paths without a shell. Select files, not folders. Use **Settings → Check again** after installing Fit.

## Leave instructions on a shelf

Choose **Add note…** or press **Ctrl+I**. Write a reminder of up to 2,000 characters, then **Save note**. The first line appears above the stack and on the floating shelf. Hover over the text in the full list to read more, or use **Edit note…** to change it. Save an empty note to clear it. The floating shelf also has **••• → Shelf note…**.

Notes stay with their shelf through switches, renames and removal of items, even when the shelf is empty. They're for this session only: deleting the shelf or quitting forgets them. Notes aren't included when you drag, copy or export shelf items.

## Copy to a folder

1. Select rows, or leave everything unselected to copy the entire shelf. Choose **Copy to folder…** above the stack, in a row’s context menu or under **•••** on the floating shelf.
2. Choose **Browse…** or select a recent folder. **Review source items** shows the paths captured when you opened the dialog. Check the destination, then choose **Copy here**. Browsing and selecting alone never copy anything.
3. Shelf makes new copies in the background. Existing names get a number, such as `Report (2).txt`; folders are copied recursively, never merged. Neither originals nor shelf items are removed, even with auto-clear enabled. Use **Cancel** in the status bar to stop between files.

Suggestions show up to eight folders, most recent first, and count **completed** folder copies and ZIP exports, not individual files. Failed or canceled transfers, clipboard copies and external drags don’t count. Folder paths are not checked until you copy. Suggestions are session-only by default. Opt into **Settings → Destination suggestions → Keep folder suggestions between sessions** to store paths and counts locally in `%LOCALAPPDATA%\Rusty\Shelf.WinUI\destinations.json`. Disable it to clear the saved list, or **Clear suggestions** to forget both current and saved entries. Neither action touches the folders.

## Shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+M / Ctrl+B | Float or manage / toggle the sidebar |
| Ctrl+N / F2 / Ctrl+Tab | Create, rename or switch shelves |
| Ctrl+O / Ctrl+Shift+O | Add files / folders |
| Ctrl+V / Ctrl+C | Paste / copy files |
| Ctrl+I / Ctrl+Shift+F | Edit shelf note / choose a folder for copies |
| Ctrl+A / Esc | Select all / clear the selection; Esc also cancels a drag |
| Ctrl+Shift+S | Export a new ZIP |
| F5 / Delete | Refresh availability / remove selected references with confirmation |

## Safety, privacy and limits

- **Originals never move or get deleted by Shelf.** File and folder references point to their current contents. Unavailable paths are marked; restore or deselect them before sending. A second copy of the same path is ignored on that shelf. Removing or clearing items affects only shelf references.
- **Auto-clear is off by default.** It removes only the sent references when Windows OLE reports an accepted **copy** drop. A canceled, rejected or failed drag, clipboard or folder copy, ZIP export or Fit launch never clears the shelf. Acceptance is not proof that a receiving app finished its own work.
- Shelf names and lists last only for this session. Clipboard text and image data become real UTF-8 `.txt` and `.png` files in `%LOCALAPPDATA%\Rusty\Shelf.WinUI\Clips`. These remain on disk so other apps can finish reading them. Use **Settings → Open clips folder** to manage them yourself. Appearance, behavior and session lock files are under `%LOCALAPPDATA%\Rusty\Shelf.WinUI`.
- ZIP export streams files in the background. It retains folder structure and empty folders, suffixes colliding names, refuses links, junctions and reparse points, and never replaces an existing file. Choose a destination outside the source folders. Cancellation or failure does not publish a partial ZIP. Explorer and email clients handle their own filename conflicts.
- Folder copies use the same source checks as ZIP export. Choose an existing, writable folder outside the source folders. Copies are prepared in a staging folder at the destination, then published one top-level item at a time. If publication is interrupted, already completed items stay and Shelf reports how many were copied. An unavailable recent folder can be replaced with **Browse…**.
- Supported image sources include PNG/JPEG clipboard formats, Windows bitmaps, a virtual browser image file, and inline image data. BMP, PNG, JPEG, GIF and WebP clips become a single PNG frame. Clips are size-limited (64 MiB input; additional image dimension and memory limits apply). If the browser supplies just an HTTPS image link, Shelf asks before contacting that host. Downloads use Windows HTTPS without redirects, cookies or automatic authentication. Other links can be collected as text.
- No clipboard history, uploads or telemetry. The automatic target watches Windows drag and capture signals, not file contents. Some sources do not expose these signals; use **Float shelf** or paste instead. Run both apps at the same privilege level. Destinations must accept standard Windows `CF_HDROP` files. A browser that withholds image data may require **Copy image** or saving a file first.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Shelf.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyShelf.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Shelf.exe` in the build output. Keep `rusty-shelf-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK (including `rc.exe`). Dependencies include the vendored `pulse_ui`/eframe, `windows` for OLE, file copying and WinHTTP, `rfd`, `image`, `serde_json`, `zip` and `tempfile`. No separate runtime service is required.

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1
```

Use `.\release.ps1 -Architecture arm64` with the corresponding Rust target and MSVC libraries for ARM64. Tests exercise native OLE data objects, browser image streams, Unicode, shelf notes, destination history, selection and handoff rules, folder copies, ZIP round trips and failure paths without replacing the system clipboard.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
