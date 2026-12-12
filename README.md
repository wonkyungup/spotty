<p align="center"><img src="crates/spotty-app/assets/spotty.svg" width="128" height="128" alt="Spotty icon"></p>

<h1 align="center">Spotty</h1>

**Find any file on your drives by name, as fast as you can type.**
Spotty indexes the 1.6 million files on a typical C: drive (or a Mac's whole disk) in seconds, then filters them on every keystroke.

- Platforms: **Windows 10/11** (NTFS drives) and **macOS** (APFS). The search, filters, results and settings are the same on both; only how the disk is read and the system integration differ. **On a Mac, start with the [macOS guide](docs/macos.md)**: opening an unsigned app the first time and granting Full Disk Access.
- License: [GPL-3.0-or-later](LICENSE)

---

## What it is

File Explorer search is slow, and Windows Search only covers the folders it has indexed. On a Mac, Spotlight skips much of the disk and `find` takes its time.
Spotty keeps the **name of every file and folder on your drives** in memory and narrows the list down while you type.

- **Fast indexing**: on Windows, reads the NTFS Master File Table (MFT) directly, so the whole C: drive (about 1.6M entries) is indexed in 6–7 seconds. On macOS, reads folders in parallel with `getattrlistbulk`: the whole disk (about 1.7M entries) in about 10 seconds.
- **Your drives, your choice** (Windows): the system drive (C:) to begin with. The drive button in the toolbar lists the machine's fixed disks and USB drives by name, as Explorer does; tick the ones to search, all in one list. NTFS drives are read through their MFT; others (FAT, exFAT) are walked folder by folder.
- **Instant restarts**: the index is saved to disk, so from the second launch on the list appears in under a second. A drive that changed too much while Spotty was closed, or was just plugged in, is read again in the background while the others are already searchable.
- **Live updates**: files you create, delete or rename show up within about a second, by following the NTFS change journal (USN Journal) on Windows and FSEvents on macOS. Only what changed is put into the results, so even a build writing thousands of files costs little. On macOS, changes made while Spotty was closed are caught up from FSEvents' history on the next launch.
- **Steady**: the change journal also reports changes to a drive's root folder; those never move it, so the index cannot loop. Settings are written aside and swapped in, so they survive the app being ended mid-write.
- **Light on memory**: about 140 MB in Task Manager for 1.6M files (about 180 MB on macOS for 1.7M). Every name is kept in one string, with no lowercase copies (case is ignored while comparing), and each entry takes 24 bytes.
- **Smooth UI**: drawn on the GPU with [gpui](https://github.com/zed-industries/zed) and a virtual list, so millions of rows scroll and sort without stutter.

## Features

### Search
- Results update as you type. Matching ignores case.
- Separate words with spaces to find names that contain **all** of them, e.g. `report 2026 pdf`.
- Spotty searches file and folder **names**, not their contents.
- **Filters without the syntax**: type `/` in the search box for a menu of filters: kind, files or folders, extension, path, size and date modified. Pick one with the arrow keys and Enter, or click it.
  - The box then waits for the value and explains, under it, what the filter does, with examples written exactly as you type them (`size:>100mb`: bigger than 100 MB).
  - While you type, it says whether the value works. Enter turns it into a **chip** in front of your text only when it does; Esc drops the filter.
  - A filter typed by hand (`ext:pdf`) becomes a chip on Enter too. Text with spaces goes in quotes: `path:"program files"`.
  - Click a chip's × to remove it, or press Backspace in an empty box to remove the last one.
  - Every chip must hold, so a second extension or kind chip joins the first instead (`pdf;docx`).

| Write | Finds |
|---|---|
| `report 2026` | names containing both words |
| `"annual report"` | names containing the phrase, space included |
| `pdf \| hwp` · `pdf\|hwp` | either one; works for the filters below too (`ext:pdf \| size:>1gb`) |
| `*.log` · `report?.txt` | the **whole** name fits the pattern: `*` any run of characters, `?` one |
| `ext:pdf` · `ext:pdf;docx` | files with one of these extensions |
| `path:projects` · `path:"program files"` · `src\main` | the full path (folders and name) contains it; a word with `\` or `/` is matched against paths |
| `kind:image` · `kind:document;video` | files of a kind: `image`, `document`, `video`, `audio`, `archive`, `program`, `code` (by extension) |
| `type:file` · `type:folder` | only files, or only folders |
| `size:>100mb` · `size:<1kb` · `size:10mb..1gb` | files by size; `size:100mb` alone means that much or more, `size:empty` finds empty files |
| `dm:today` · `dm:yesterday` · `dm:7d` · `dm:2w` · `dm:3m` · `dm:1y` | modified today, yesterday, or in the last 7 days, 2 weeks, 3 months, a year |
| `dm:2026-12-01` · `dm:2026-12` · `dm:2026` · `dm:>=2026-01-01` · `dm:2025..2026-03` | modified on that day, in that month or year, from that day on, or between |

For example `invoice ext:pdf path:downloads`, or `ext:mp4 size:>1gb dm:<2025` for big old videos.

Names are matched as they are typed: on macOS, which often keeps Korean and accented names decomposed (`발` as ㅂ + ㅏ + ㄹ), Spotty composes them, so `dog발` finds a folder named so in Finder.

Korean works too: `크기:>100mb`, `날짜:오늘`, `날짜:어제`, `날짜:7일`, `날짜:2주`, `날짜:3개월`, `날짜:1년`, `종류:사진`, `종류:문서`, `유형:폴더`. Dates are in local time.

### Results
- Columns: Name · Path · Date modified · Type · Size.
- **Click a column header to sort**, and click again to reverse. Sorting 1.6M entries is instant.
- Sizes read like Explorer's: B / KB / MB / GB / TB. On macOS a size is the space the file takes on disk, as `du` and Finder's "on disk" report it (a sparse disk image shows what it really uses, not its full length).
- On Windows, icons are the same ones Explorer shows.

### Selecting and opening
- **Multi-select**: Ctrl+click, Shift+click, Shift+arrow keys, Ctrl+A.
- **Double-click / Enter**: open the file.
- **Ctrl+Enter**: open the containing folder in Explorer with the file selected.
- **Right-click**: the **native Windows context menu**, the same one Explorer shows (open with, copy, compress, menus added by installed apps, and so on), plus **Open file location** at the top. It works on several selected items at once.
- On macOS, right-click shows a native menu with what Finder offers: **Open**, **Open With ▸** (the default app first), **Show in Finder**, **Get Info**, **Copy Path** and **Move to Trash**.
- On macOS, ⌘ works wherever Ctrl is named below.
- On macOS, the Spotty menu in the menu bar has **Hide Spotty**, **Hide Others**, **Show All** and **Quit Spotty**, in Spotty's language.
- **Details pane**: a large icon, size, location, date modified and a **Properties** button. With several items selected, it shows how many and their total size.

### Tabs and windows
- Each tab keeps its own search and sort order.
- **Drag a tab off the tab bar** and it becomes a new window that follows the pointer.
- Drag tabs within the tab bar to reorder them.

### Theme
- Dark, light, or follow the system setting.

### Picking up where you left off
- The theme, language, drives, window size and position, open tabs (with their searches and sort orders) and the details pane are restored on the next launch.
- The window's place is saved the moment it closes (the X button, Alt+F4, or Ctrl+W on the last tab) and when Spotty quits (⌘Q, the tray or menu bar icon's **Quit**, the Dock), so a change made just before quitting is kept.
- If the screen the window was on is gone, the window opens centred instead.

### Running in the background
- Closing the last window leaves Spotty in the notification area (the menu bar on macOS), still following changes on disk, so it is ready the moment you call it.
- The notification area icon: click to open; right-click for **Hotkey…**, **Keep running when closed**, **Start with Windows** and **Quit**.
- The macOS menu bar icon offers the same: **Open**, **Hotkey…**, **Keep running when closed**, **Open at Login** and **Quit**. Clicking the Dock icon with no window open opens one.
- **A global hotkey** brings Spotty to the front from anywhere. There is none at first, so no combination another program uses is taken. Pick one with **Hotkey…**: press the combination (with Ctrl, Alt or Win; on macOS ⌃, ⌥ or ⌘), then **Save**. If another program already holds it, the dialog says so; **Turn off** removes it.
- Starting Spotty again while it runs in the background shows the running copy rather than starting a second one.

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
| Ctrl+W | Close tab (the last one closes the window) |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| ↑ ↓ / Page Up, Page Down | Move the selection (hold Shift to extend it) |
| Ctrl+A | Select all (outside the search box) |
| Enter | Open |
| Ctrl+Enter | Open file location |
| F5 | Search the current tab again |
| ⌘Q · ⌘H · ⌥⌘H (macOS) | Quit Spotty · Hide it · Hide the other apps (also in the Spotty menu) |
| The hotkey you pick (notification area or menu bar icon → Hotkey…) | Bring Spotty to the front from anywhere |

## Administrator rights and UAC

Reading the MFT and following the change journal require **administrator rights**.

- On the **first launch, Windows shows a UAC prompt once**. If you allow it, Spotty registers a **Task Scheduler task named "Spotty"**, and from then on it starts with administrator rights without a prompt.
- If you decline, Spotty walks folders one by one with normal rights instead. Indexing is much slower (a minute or more for the whole C: drive) and **there are no live updates**. You can switch at any time with **Restart as administrator** in the status bar.
- To remove the task: `schtasks /Delete /TN Spotty /F` (from an administrator command prompt).

## Full Disk Access (macOS)

Step by step, with the first launch of an unsigned app: the [macOS guide](docs/macos.md).

macOS hides much of the disk (Mail, Safari, other apps' data, parts of `~/Library`) from apps without **Full Disk Access**, so Spotty asks for it before indexing anything.

- Without it, a window explains how to turn it on and stays until it is granted: **System Settings → Privacy & Security → Full Disk Access**.
- Started from a terminal, macOS asks this of the terminal app (Terminal, iTerm, …), and the window names it.
- Once granted, Spotty notices within a second, reads the whole disk and opens its window. Some apps only get access after starting again: **Restart** does that.

## Files Spotty keeps

Everything lives in `%LOCALAPPDATA%\Spotty` on Windows, and in `~/Library/Application Support/Spotty` on macOS.

| Path | Contents |
|---|---|
| `settings.txt` | Language, theme, drives, window, tabs, hotkey and background setting, one `key=value` per line. Safe to edit or delete. |
| `index.bin` | The saved index of the drives searched (about 70 MB per 1.6M files). Safe to delete; it is rebuilt on the next launch. |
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
# The program: target\release\spotty.exe (Windows), target/release/spotty (macOS)
```

On macOS, see the [macOS guide](docs/macos.md) for installing and the first launch. Building needs the Xcode command line tools and the Metal toolchain (`xcodebuild -downloadComponent MetalToolchain`). To get an app that starts from Finder, Launchpad or the Dock like any other, build it with `scripts/bundle-mac.sh` (it makes `target/release/Spotty.app`; add `--install` to copy it to `/Applications`), then give **Spotty** Full Disk Access when it asks.

To index only certain folders, pass them as arguments: `spotty.exe D:\Projects` (a copy started this way does not stay in the background).

> The program is not code-signed yet, so Windows SmartScreen may warn you on first launch. On macOS, `Spotty.app` is signed ad hoc, not with a Developer ID; the bare `target/release/spotty` opens a Terminal window when double-clicked, so use the app.

## Performance

Measured on real disks, with release builds. Windows figures are coming.

**macOS**: Mac mini, Apple M2 Pro, 16 GB, macOS 27.2, APFS SSD with about 1.74 million files and folders.

| What | Time / size |
|---|---|
| First index of the whole disk (`getattrlistbulk`, in parallel) | **10.5 s** for 1,744,199 entries |
| Sort orders built after it | 126 ms |
| Next launch: saved index read | **72 ms** (75 MB file) |
| Saving the index | 69 ms |
| Catching up after a restart: 1,000 changed folders read again | 83 ms |
| A new, renamed or deleted file showing up (FSEvents) | about 1 s |
| Search: everything (empty box) | 10 ms, then 18 ms to sort 1.74M by size |
| Search: `report` | 5.3 ms (1,796 hits) |
| Search: `dog발` (Korean, composed) | 3.7 ms |
| Search: `ext:pdf` | 3.0 ms (1,855 hits) |
| Search: `size:>1gb` | 1.3 ms |
| Search: `pdf \| hwp` | 11 ms (3,750 hits) |
| Search: `*.dmg` (whole-name pattern) | 46 ms |
| Search: `path:library type:folder` | 101 ms (354,362 hits) |
| Index in memory | entries 40 MB, names 32 MB, sort orders 20 MB |
| Memory of the app (Activity Monitor) | about 180 MB steady, about 240 MB at start-up |

Searches run on every keystroke, over all entries in parallel; sorting a result list is usually well under a millisecond. To measure on your own Mac: `cargo test --release -p spotty-index whole_disk -- --ignored --nocapture`.

## How it is built

| Crate | Role |
|---|---|
| `crates/spotty-index` | Indexing and search: reading the MFT and applying USN journal changes (Windows), reading folders and following FSEvents (macOS), precomputed sort orders, saving and loading the index |
| `crates/spotty-app` | The UI: [gpui](https://github.com/zed-industries/zed) and [gpui-component](https://github.com/longbridge/gpui-component), plus shell integration: icons, context menu and Properties on Windows; context menu, menu bar icon and Full Disk Access on macOS |

## Roadmap

- macOS: file icons, choosing volumes
- Release builds and code signing (a Homebrew tap for macOS)
- Drives plugged in while Spotty runs: they appear in the drive button's list, but a drive that was searched and is unplugged is only dropped on the next start

## License

[GNU General Public License v3.0 or later](LICENSE). You may use, change and share Spotty, also commercially, as long as what you distribute stays under the GPL with its source available.
