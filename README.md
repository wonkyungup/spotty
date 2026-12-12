# Spotty 🐶

**Find any file on your drive by name, as fast as you can type.**
Spotty indexes the 1.6 million files on a typical C: drive in a few seconds, then filters them on every keystroke.

- Platform: **Windows 10/11** (NTFS drives). macOS support is in progress.
- License: [Apache-2.0](LICENSE)

---

## What it is

File Explorer search is slow, and Windows Search only covers the folders it has indexed.
Spotty keeps the **name of every file and folder on the drive** in memory and narrows the list down while you type.

- **Fast indexing**: reads the NTFS Master File Table (MFT) directly, so the whole C: drive (about 1.6M entries) is indexed in 6–7 seconds.
- **Instant restarts**: the index is saved to disk, so from the second launch on the list appears in under a second.
- **Live updates**: files you create, delete or rename show up within about a second, by following the NTFS change journal (USN Journal).
- **Smooth UI**: drawn on the GPU with [gpui](https://github.com/zed-industries/zed) and a virtual list, so millions of rows scroll and sort without stutter.

## Features

### Search
- Results update as you type. Matching ignores case.
- Separate words with spaces to find names that contain **all** of them, e.g. `report 2026 pdf`.
- Spotty searches file and folder **names**, not their contents.

### Results
- Columns: Name · Path · Date modified · Type · Size.
- **Click a column header to sort**, and click again to reverse. Sorting 1.6M entries is instant.
- Sizes read like Explorer's: B / KB / MB / GB / TB.
- Icons are the same Windows icons Explorer shows.

### Selecting and opening
- **Multi-select**: Ctrl+click, Shift+click, Shift+arrow keys, Ctrl+A.
- **Double-click / Enter**: open the file.
- **Ctrl+Enter**: open the containing folder in Explorer with the file selected.
- **Right-click**: the **native Windows context menu**, the same one Explorer shows (open with, copy, compress, menus added by installed apps, and so on), plus **Open file location** at the top. It works on several selected items at once.
- **Details pane**: a large icon, size, location, date modified and a **Properties** button. With several items selected, it shows how many and their total size.

### Tabs and windows
- Each tab keeps its own search and sort order.
- **Drag a tab off the tab bar** and it becomes a new window that follows the pointer.
- **Drag a window by its tab onto another Spotty window's tab bar** and it joins that window as a tab. Keep holding the button to choose where it goes.
- Drag tabs within the tab bar to reorder them.

### Theme
- Switch between dark and light with one click.

### Language
- Korean, English, Japanese and Simplified Chinese. Spotty starts in the system's language (English if it speaks none of these).
- Pick another from the 🌐 button in the toolbar; every window switches at once, and the choice is kept for the next launch.

### The dog
- While the drive is being indexed, the Spotty dog walks across the screen leaving paw prints.
- When a search finds nothing, the dog sniffs around, puzzled.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| Ctrl+T | New tab |
| Ctrl+W | Close tab |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| ↑ ↓ / Page Up, Page Down | Move the selection (hold Shift to extend it) |
| Ctrl+A | Select all (outside the search box) |
| Enter | Open |
| Ctrl+Enter | Open file location |
| F5 | Search the current tab again |

## Administrator rights and UAC

Reading the MFT and following the change journal require **administrator rights**.

- On the **first launch, Windows shows a UAC prompt once**. If you allow it, Spotty registers a **Task Scheduler task named "Spotty"**, and from then on it starts with administrator rights without a prompt.
- If you decline, Spotty walks folders one by one with normal rights instead. Indexing is much slower (a minute or more for the whole C: drive) and **there are no live updates**. You can switch at any time with **Restart as administrator** in the status bar.
- To remove the task: `schtasks /Delete /TN Spotty /F` (from an administrator command prompt).

## Files Spotty keeps

Everything lives in `%LOCALAPPDATA%\Spotty`.

| Path | Contents |
|---|---|
| `language.txt` | The language you picked from the toolbar. Delete it to follow the system language again. |
| `index-C.bin` | The saved index for drive C: (about 110 MB). Safe to delete; it is rebuilt on the next launch. |
| `Logs\spotty.log` | How each run started and ended (last 200 lines). |
| `Logs\crash.log` | Written if Spotty crashes. Please attach it when reporting a problem. |

The index holds only file **names, paths, sizes and dates**, never file contents. Spotty sends nothing over the network.

## Installing

There are no release builds yet; please build from source.

```sh
# Rust 1.85 or newer (https://rustup.rs)
git clone https://github.com/wonkyungup/spotty
cd spotty
cargo build --release
# The program: target\release\spotty.exe
```

To index only certain folders, pass them as arguments: `spotty.exe D:\Projects`

> The program is not code-signed yet, so Windows SmartScreen may warn you on first launch.

## How it is built

| Crate | Role |
|---|---|
| `crates/spotty-index` | Indexing and search: reading the MFT, applying USN journal changes, precomputed sort orders, saving and loading the index |
| `crates/spotty-app` | The UI: [gpui](https://github.com/zed-industries/zed) and [gpui-component](https://github.com/longbridge/gpui-component), plus Windows shell integration (icons, context menu, Properties) |

## Roadmap

- macOS support (FSEvents)
- Release builds and code signing
- Running in the background

## License

[Apache License 2.0](LICENSE)
