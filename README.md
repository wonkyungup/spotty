<p align="center"><img src="crates/spotty-app/assets/spotty.svg" width="128" height="128" alt="Spotty icon"></p>

<h1 align="center">Spotty</h1>

<p align="center">
  <a href="https://github.com/wonkyungup/spotty/actions/workflows/ci.yml"><img src="https://github.com/wonkyungup/spotty/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/wonkyungup/spotty/releases/latest"><img src="https://img.shields.io/github/v/release/wonkyungup/spotty" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4" alt="Windows 10 | 11">
  <img src="https://img.shields.io/badge/macOS-APFS-000000" alt="macOS">
  <img src="https://img.shields.io/badge/Rust-1.91%2B-B7410E" alt="Rust 1.91+">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-3DA639" alt="GPL-3.0-or-later"></a>
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#keyboard-shortcuts">Shortcuts</a> ·
  <a href="#installing">Installing</a> ·
  <a href="#performance">Performance</a> ·
  <a href="docs/macos.md">macOS guide</a> ·
  <a href="#code-signing">Code signing</a>
</p>

**Find any file on your drives by name, as fast as you can type.**
Spotty indexes the 1.6 million files on a typical C: drive in about 6 seconds (a Mac's whole disk in about 10), then filters them on every keystroke.

<p align="center"><b>Windows</b></p>

<p align="center"><img src="docs/demo.gif" width="960" alt="Typing a name narrows the list at once; type / for filters by extension, size and more; drag a tab out to make it a window, and back to join it again"></p>

<p align="center"><b>macOS</b></p>

<p align="center"><img src="docs/demo-macos.gif" width="960" alt="The same on a Mac: typing a name narrows the list at once; type / for filters by extension, size and more"></p>

- Platforms: **Windows 10/11** (NTFS drives) and **macOS** (APFS). The search, filters, results and settings are the same on both; only how the disk is read and the system integration differ. **On a Mac, start with the [macOS guide](docs/macos.md)**: opening an unsigned app the first time and granting Full Disk Access.
- License: [GPL-3.0-or-later](LICENSE)

---

## What it is

File Explorer search is slow, and Windows Search only covers the folders it has indexed. On a Mac, Spotlight skips much of the disk and `find` takes its time.
Spotty keeps the **name of every file and folder on your drives** in memory and narrows the list down while you type.

- **Fast indexing**: on Windows, reads the NTFS Master File Table (MFT) directly, so the whole C: drive (about 1.6M entries) is indexed in about 6 seconds. On macOS, reads folders in parallel with `getattrlistbulk`: the whole disk (about 1.7M entries) in about 10 seconds.
- **Every drive** (Windows): all of the machine's fixed disks and USB drives are searched, with nothing to pick. Plugged in a USB drive, or taken one out? Press **F5** (or pick **Refresh** in the `/` menu): the drives are looked for and read again as at a new start, the saved ones in a moment. The status bar says which drive is being read (`Reading drive E:…`). Fixed NTFS drives are read through their MFT and followed live; USB drives and FAT or exFAT drives are walked folder by folder, so Windows can still eject them. A drive that does not answer within 10 seconds (a USB stick failing to read) is left out, and the others are searched as usual.
- **Instant restarts**: the index is saved to disk, so from the second launch on the list appears in under a second. A drive that changed too much while Spotty was closed, or was just plugged in, is read again in the background while the others are already searchable.
- **Live updates**: files you create, delete or rename show up at once on Windows (well under a tenth of a second) and within about a second on macOS, by following the NTFS change journal (USN Journal) on Windows and FSEvents on macOS. Only what changed is put into the results, so even a build writing thousands of files costs little. On macOS, changes made while Spotty was closed are caught up from FSEvents' history on the next launch.
- **Steady**: the change journal also reports changes to a drive's root folder; those never move it, so the index cannot loop. Settings are written aside and swapped in, so they survive the app being ended mid-write.
- **Light on memory**: about 140 MB in Task Manager for 1.6M files (about 180 MB on macOS for 1.7M). Every name is kept in one string, with no lowercase copies (case is ignored while comparing), and each entry takes 24 bytes.
- **Smooth UI**: drawn on the GPU with [gpui](https://github.com/zed-industries/zed) and a virtual list, so millions of rows scroll and sort without stutter.

## Features

### Search
- Results update as you type. Matching ignores case.
- Separate words with spaces to find names that contain **all** of them, e.g. `report 2026 pdf`.
- Spotty searches file and folder **names**, not their contents.
- **Filters without the syntax**: type `/` in the search box for a menu of filters: kind, files or folders, extension, path, size and date modified, and last **Refresh**, which reads the index again as F5 does. Pick one with the arrow keys and Enter, or click it.
  - The box then waits for the value and explains, under it, what the filter does, with examples written exactly as you type them (`size:>100mb`: bigger than 100 MB).
  - While you type, it says whether the value works. Enter turns it into a **chip** in front of your text only when it does; Esc drops the filter.
  - A filter typed by hand (`ext:pdf`) becomes a chip on Enter too. Text with spaces goes in quotes: `path:"program files"`.
  - Click a chip's × to remove it, or press Backspace in an empty box to remove the last one.
  - Every chip must hold, so a second extension or kind chip joins the first instead (`pdf;docx`).

| Write | Finds |
|---|---|
| `report 2026` | names containing both words |
| `cd;test` | the same as `cd test`: `;` separates words as a space does, narrowing step by step (in a filter it lists values instead: `ext:pdf;docx`) |
| `"annual report"` | names containing the phrase, space included |
| `pdf \| hwp` · `pdf\|hwp` | either one; works for the filters below too (`ext:pdf \| size:>1gb`) |
| `*.log` · `report?.txt` | the **whole** name fits the pattern: `*` any run of characters, `?` one |
| `ext:pdf` · `ext:pdf;docx` | files with one of these extensions |
| `path:projects` · `path:"program files"` · `src\main` | the full path (folders and name) contains it; a word with `\` or `/` is matched against paths |
| `d:` | everything on drive D:, like `d:\` |
| `kind:image` · `kind:document;video` | files of a kind: `image`, `document`, `video`, `audio`, `archive`, `program`, `code` (by extension) |
| `type:file` · `type:folder` | only files, or only folders |
| `size:>100mb` · `size:<1kb` · `size:10mb..1gb` | files by size; `size:100mb` alone means that much or more, `size:empty` finds empty files |
| `dm:today` · `dm:yesterday` · `dm:7d` · `dm:2w` · `dm:3m` · `dm:1y` | modified today, yesterday, or in the last 7 days, 2 weeks, 3 months, a year |
| `dm:2026-12-01` · `dm:2026-12` · `dm:2026` · `dm:>=2026-01-01` · `dm:2025..2026-03` | modified on that day, in that month or year, from that day on, or between |

For example `invoice ext:pdf path:downloads`, or `ext:mp4 size:>1gb dm:<2025` for big old videos.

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
- **Several windows**: drag a tab off the tab bar and let go, inside the window or out, and it becomes a window of its own right there, with its search and sort order. While you hold it only the tab follows the pointer, beyond the window too; nothing opens until you let go.
- **Join windows again**: let the tab go over another Spotty window's tab bar and it takes its place among those tabs. A window whose only tab leaves closes.
- **Reorder**: drag tabs along the tab bar. Changed your mind halfway? Let go on the tab bar and the tab stays.
- **Many tabs**: they narrow together, as in a browser, so all of them and the **+** button stay in view.

### Theme
- Dark, light, or follow the system setting.

### Picking up where you left off
- The theme, language, window size and position, open tabs (with their searches and sort orders) and the details pane are restored on the next launch.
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
| F5 | Read the index again: drives plugged in or taken out are picked up (also **Refresh** in the `/` menu) |
| ⌘Q · ⌘H · ⌥⌘H (macOS) | Quit Spotty · Hide it · Hide the other apps (also in the Spotty menu) |
| The hotkey you pick (notification area or menu bar icon → Hotkey…) | Bring Spotty to the front from anywhere |

## Administrator rights and UAC

Reading the MFT and following the change journal require **administrator rights**.

- On the **first launch, Windows shows a UAC prompt once**. If you allow it, Spotty registers a **Task Scheduler task named "Spotty"**, and from then on it starts with administrator rights without a prompt.
- If you decline, Spotty walks folders one by one with normal rights instead. Indexing is slower (about 8 seconds for the whole C: drive when Windows has the folders cached, up to a minute or more right after a reboot) and **there are no live updates**. You can switch at any time with **Restart as administrator** in the status bar.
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
| `settings.txt` | Language, theme, window, tabs, hotkey and background setting, one `key=value` per line. Safe to edit or delete. |
| `index.bin` | The saved index of the drives searched (about 90 MB per 1.6M files). Safe to delete; it is rebuilt on the next launch. |
| `Logs\spotty.log` | How each run started and ended (last 200 lines). |
| `Logs\crash.log` | Written if Spotty crashes. Please attach it when reporting a problem. |

The index holds only file **names, paths, sizes and dates**, never file contents. Spotty sends nothing over the network.

## Installing

Download from [Releases](https://github.com/wonkyungup/spotty/releases):

| File | For |
|---|---|
| `Spotty-Setup-<version>-x64.exe` | **Windows, installed.** One UAC prompt while installing; Spotty then starts as administrator without one. Removed from Settings → Apps, which also takes away its scheduled task and asks whether to delete its settings. |
| `Spotty-<version>-windows-x64.zip` | Windows, portable: `spotty.exe` alone, run from anywhere. |
| `Spotty-Setup-<version>-arm64.exe`, `Spotty-<version>-windows-arm64.zip` | The same for Windows on ARM (Snapdragon and other ARM PCs). |
| `Spotty-<version>-macos-arm64.dmg` | macOS 11 or newer on Apple silicon (M1 or later). Open it and drag **Spotty** onto **Applications**; see the [macOS guide](docs/macos.md) for the first launch. |
| `Spotty-<version>-macos-x64.dmg` | The same for Intel Macs. (Apple menu → About This Mac shows which chip a Mac has.) |

To index only certain folders, pass them as arguments: `spotty.exe D:\Projects` (a copy started this way does not stay in the background).

> The program is not code-signed yet, so Windows SmartScreen may warn you on first launch: click **More info**, then **Run anyway** (see [Code signing](#code-signing)). On macOS, `Spotty.app` is signed ad hoc, not with a Developer ID.

To build it yourself, see [Building from source](#building-from-source).

## Performance

Measured on real disks with release builds, nothing else using the disk.

| | Windows | macOS |
|---|---|---|
| Disk | NVMe SSD (Crucial P3), the C: drive | APFS SSD, the whole disk |
| Files and folders | **1.6 million** | **1.74 million** |
| First index | **5.6 s** (reading the MFT) | **10.5 s** (`getattrlistbulk`, in parallel) |
| Next launch | **155 ms** | **72 ms** |
| A new file showing up | **72 ms** (USN change journal) | **about 1 s** (FSEvents) |
| Memory of the app | about 140 MB | about 180 MB |

<details>
<summary><b>Every figure</b></summary>

| What | Windows | macOS |
|---|---|---|
| First index | 5.6 s for 1,575,791 entries | 10.5 s for 1,744,199 entries |
| Sort orders built after it | 191 ms | 126 ms |
| Next launch: saved index read | 155 ms (91 MB file) | 72 ms (75 MB file) |
| Saving the index | 143 ms | 69 ms |
| Catching up after a restart | replayed from the change journal | 83 ms for 1,000 changed folders |
| Without administrator rights (folders walked one by one) | 7.6 s for 1,659,067 entries, no live updates | — |
| Search: everything (empty box) | 17 ms, then 40 ms to sort by size | 10 ms, then 18 ms to sort by size |
| Search: `report` | 7.6 ms (2,779 hits) | 5.3 ms (1,796 hits) |
| Search: `dog발` (Korean) | 5.7 ms | 3.7 ms (names composed) |
| Search: `ext:pdf` | 4.5 ms | 3.0 ms |
| Search: `size:>1gb` | 2.1 ms | 1.3 ms |
| Search: `pdf \| hwp` | 10 ms (442 hits) | 11 ms (3,750 hits) |
| Search: whole-name pattern | `*.dll`: 73 ms (90,729 hits) | `*.dmg`: 46 ms |
| Search: path and type | `path:windows type:folder`: 177 ms (220,403 hits) | `path:library type:folder`: 101 ms (354,362 hits) |
| Index in memory | entries 36 MB, names 45 MB, sort orders 18 MB, record ids 6 MB | entries 40 MB, names 32 MB, sort orders 20 MB |
| Memory of the app | about 140 MB (Task Manager) | about 180 MB steady, 240 MB at start-up (Activity Monitor) |

The walk without administrator rights ran with Windows' folder cache warm; right after a reboot it takes longer.

</details>

Searches run on every keystroke, over all entries in parallel; sorting a result list is usually well under a millisecond. To measure on your own machine:

```sh
# Windows, from an administrator prompt
cargo test --release -p spotty-index whole_drive -- --ignored --nocapture
# macOS
cargo test --release -p spotty-index whole_disk -- --ignored --nocapture
```

## Building from source

```sh
# Rust 1.91 or newer (https://rustup.rs)
git clone https://github.com/wonkyungup/spotty
cd spotty
cargo build --release
# The program: target\release\spotty.exe (Windows), target/release/spotty (macOS)
```

On macOS, building needs the Xcode command line tools and the Metal toolchain (`xcodebuild -downloadComponent MetalToolchain`). The bare `target/release/spotty` opens a Terminal window when double-clicked, so to get an app that starts from Finder, Launchpad or the Dock like any other, build it with `scripts/bundle-mac.sh` (it makes `target/release/Spotty.app`; add `--install` to copy it to `/Applications`, `--arch arm64` (Apple silicon) or `--arch x64` (Intel) to build for one chip, `--universal` for one app that runs on both, `--dmg` for a disk image), then give **Spotty** Full Disk Access when it asks. See the [macOS guide](docs/macos.md) for the first launch.

## How it is built

| Crate | Role |
|---|---|
| `crates/spotty-index` | Indexing and search: reading the MFT and applying USN journal changes (Windows), reading folders and following FSEvents (macOS), precomputed sort orders, saving and loading the index |
| `crates/spotty-app` | The UI: [gpui](https://github.com/zed-industries/zed) and [gpui-component](https://github.com/longbridge/gpui-component), plus shell integration: icons, context menu and Properties on Windows; context menu, menu bar icon and Full Disk Access on macOS |

## Roadmap

- macOS: file icons, choosing volumes
- Code signing (Windows; a Developer ID and a Homebrew tap for macOS)

## Code signing

Windows releases are not code-signed yet, so the first time you run the installer or `spotty.exe`, Windows SmartScreen may show **Windows protected your PC**. Click **More info**, then **Run anyway**. On macOS, see the [macOS guide](docs/macos.md).

Every file on the [Releases](../../releases) page is built from this repository by the [Release workflow](.github/workflows/release.yml) on GitHub Actions, not on anyone's own machine; each release links to the workflow run that built it.

Changes from anyone else (pull requests) are reviewed by [wonkyungup](https://github.com/wonkyungup) before they are merged.

### Privacy policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

Spotty reads file and folder names on your own drives and keeps its index and settings on your computer; it has no telemetry and does not check for updates.

## License

[GNU General Public License v3.0 or later](LICENSE). You may use, change and share Spotty, also commercially, as long as what you distribute stays under the GPL with its source available.
