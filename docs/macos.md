# Spotty on macOS

Spotty is not signed with an Apple Developer ID yet, so macOS asks you to confirm it the first time, and it needs **Full Disk Access** to see your whole disk. Both take a minute, once.

- Needs macOS 11 or later, on Apple silicon or Intel.
- Spotty reads file **names, sizes and dates** only, never what is inside files, and sends nothing over the network.

## 1. Install

**From a release:** download `Spotty-<version>-macos-arm64.dmg` (Apple silicon, M1 or later) or `Spotty-<version>-macos-x64.dmg` (Intel; Apple menu → About This Mac shows the chip) from the [Releases page](https://github.com/wonkyungup/spotty/releases), open it, and drag **Spotty** onto the **Applications** folder next to it. Then eject the disk image.

**From source:**

```sh
git clone https://github.com/wonkyungup/spotty
cd spotty
xcodebuild -downloadComponent MetalToolchain   # once, if the build asks for Metal
scripts/bundle-mac.sh --install                # builds Spotty.app into /Applications
```

A copy you build yourself never needs step 2: macOS only questions apps downloaded from the internet.

## 2. Open it the first time

Double-click **Spotty** in Applications. macOS says it cannot check it for malicious software and offers only **Done**. Then:

1. Open **System Settings → Privacy & Security**.
2. Scroll down to the message about Spotty and click **Open Anyway**.
3. Confirm with your password or Touch ID, then **Open**.

From then on it opens like any other app.

Or, in Terminal, take the downloaded mark off it (same effect):

```sh
xattr -dr com.apple.quarantine /Applications/Spotty.app
```

> If macOS says Spotty "is damaged and can't be opened", it is the same mark: run the command above.

## 3. Give it Full Disk Access

Without it, macOS hides much of the disk (Mail, Safari, other apps' data, parts of `~/Library`), so Spotty asks first and indexes nothing until then. Its window walks you through it:

1. Click **Open System Settings** in Spotty's window (or go to **System Settings → Privacy & Security → Full Disk Access**).
2. Turn on **Spotty**. If it is not in the list, click **+** and pick **Applications → Spotty**.
3. Spotty notices within a second, closes that window and reads the disk (about 10 seconds for 1.7 million files). If it does not, click **Restart** in its window.

## After updating

A new Spotty is a different app to macOS until it is signed with a Developer ID, so the permission may not carry over. If the Full Disk Access window comes back:

- in **Full Disk Access**, turn **Spotty** off and on again (or remove it with **−** and add it again);
- for a downloaded update, repeat step 2 as well.

## Everyday use

- **Menu bar icon**: Spotty stays there after its window closes, following changes on disk. Its menu has **Open**, **Hotkey…**, **Keep running when closed**, **Open at Login** and **Quit**.
- **Global hotkey**: none at first. Pick one with **Hotkey…** (hold ⌃, ⌥ or ⌘ with it).
- **⌘Q** quits Spotty entirely, menu bar icon and all.
- **Right-click** a result for Open, Open With, Show in Finder, Get Info, Copy Path and Move to Trash.

## Removing it

1. Quit Spotty (**⌘Q**, or **Quit** in its menu bar icon's menu).
2. Delete **Spotty** from Applications.
3. Delete its index and settings: `~/Library/Application Support/Spotty`.
4. If you turned on **Open at Login**: `~/Library/LaunchAgents/app.spotty.plist`.
5. Remove it from **Full Disk Access** in System Settings (**−**).
