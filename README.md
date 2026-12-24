<h1 align="center">ryfile</h1>

<h3 align="center">A fast file manager for the Linux desktop, in pure Rust.</h3>

<p align="center">
Tabs and two panes, a real quick look, servers and phones built in, transfers that show their work.<br>
A window in a few milliseconds, about 20 MB of its own memory, zero CPU when idle.
</p>

<p align="center">
  <a href="https://github.com/rylos/ryfile/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/rylos/ryfile?include_prereleases&label=release"></a>
  <a href="https://aur.archlinux.org/packages/ryfile-bin"><img alt="AUR ryfile-bin" src="https://img.shields.io/aur/version/ryfile-bin?label=AUR%20-bin"></a>
  <a href="https://aur.archlinux.org/packages/ryfile-git"><img alt="AUR ryfile-git" src="https://img.shields.io/aur/version/ryfile-git?label=AUR%20-git"></a>
  <a href="LICENSE"><img alt="License: AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-blue"></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-orange">
  <img alt="Wayland and X11" src="https://img.shields.io/badge/Wayland%20%2B%20X11-any%20desktop-333">
  <img alt="Status: beta" src="https://img.shields.io/badge/status-beta-blue">
</p>

<p align="center">
  <a href="#light-measured"><b>Light</b></a> ·
  <a href="#why-ryfile"><b>Why</b></a> ·
  <a href="#quick-look"><b>Quick look</b></a> ·
  <a href="#power-tools"><b>Power tools</b></a> ·
  <a href="#features"><b>Features</b></a> ·
  <a href="#install"><b>Install</b></a> ·
  <a href="#keyboard"><b>Keyboard</b></a> ·
  <a href="#more"><b>More</b></a>
</p>

<p align="center">
  <img src="docs/screenshots/main.png" alt="ryfile: tabs, the list with colour labels and the info panel with a photo's details" width="100%">
</p>

A file manager drawn natively with egui, at home on Wayland (Hyprland, Sway, niri, KDE Plasma,
GNOME) and on any X11 desktop. It shares the trash, bookmarks, thumbnails, tags and clipboard with
the file managers you already have. English and Italian.

> [!NOTE]
> **Beta.** Every feature listed here works and is tested; expect rough edges until 1.0.

## Light, measured

| | |
|---|---|
| **Window on screen** | **~7 ms** with ryfile kept in memory (the default); ~0.3 s from cold |
| **Own memory** | **~20 MB** idle (anonymous memory; ~78 MB resident with the GL driver mapped) |
| **CPU when idle** | **0**: it draws only when something changes |
| **Big folders** | **100,000 files** read, stat'ed and sorted in natural order in **~130 ms**; the list draws only the visible rows |
| **Copies** | a reflink first (instant on btrfs, XFS, bcachefs), then `copy_file_range` in the kernel |
| **Download** | one **22 MB** binary, linked only to the C library: SMB, SFTP, MTP and D-Bus clients built in |

<sub>Measured on ryfile 0.8.0: Ryzen 7 1800X, NVMe with btrfs, Hyprland on an RTX 2060 SUPER.
Own memory is the anonymous memory in `smaps_rollup`, after the window settled; the rest of the
resident size is program code and the graphics driver mapped from disk.</sub>

## Why ryfile

- **Fast by construction.** Rust from top to bottom, folders read on a background thread,
  lists virtualized, thumbnails decoded by a pool of workers, newest request first.
- **It shows its work.** Every copy and move has a window with the current file, both progress
  bars, speed, average, peak, ETA and a live speed chart; pause it, cap its speed, answer
  conflicts with both files side by side, verify the copy with xxh3.
- **Looks like `ll`.** The icons and colours of [eza](https://github.com/eza-community/eza):
  permissions, sizes and dates coloured the way your terminal shows them.
- **Keyboard first, mouse friendly.** Type to jump, `/` to filter, F5/F6 between panes, F2
  renames, `+` selects by pattern, Ctrl+Z undoes; drag and drop, rubber band and context menus as well.
- **A good neighbour.** The freedesktop trash, the GTK bookmarks, the shared thumbnail cache,
  `mimeapps.list`, tags and ratings in the same extended attributes KDE uses, and the Wayland
  clipboard: copy here, paste in any other file manager, and the other way round.
- **Servers built in.** SMB, SFTP with your `~/.ssh/config`, keys and agent, and Android phones
  over MTP, in pure Rust: films and music on a server play at once, without being fetched first.
- **Yours.** No account, no telemetry. Free software under the AGPL.

## Quick look

<kbd>Space</kbd> opens what is under the cursor, without leaving the list; the arrows move to the
next file.

- **Video and audio**, played by libmpv with hardware decoding: seek, volume, full screen, the
  audio track and the subtitles to use (<kbd>#</kbd>, <kbd>V</kbd>). <kbd>I</kbd> shows the
  technical details: decoder, codec, picture and HDR format, frame rate, bitrates, dropped frames.
- **PDF**, every page, with zoom and the page you are on.
- **Photos** with zoom and pan, EXIF orientation and HEIC.
- **Text and code** with syntax colours and selectable text, and a built-in editor one key away.
- **The info panel** grows the same preview beside the list, with the photo, video and audio
  details, the rating, the tags and a comment of your own.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/video.jpg" alt="A video playing in the quick look with its technical details"><br><sub><b>Video</b>: hardware decoding, tracks and the technical details</sub></td>
    <td width="50%"><img src="docs/screenshots/preview.png" alt="Source code in the quick look with syntax colours"><br><sub><b>Text and code</b>: syntax colours, selectable text</sub></td>
  </tr>
</table>

## Power tools

- **Tabs and two panes**: pinned tabs, saved layouts of tabs and panes, <kbd>Ctrl</kbd>
  <kbd>Tab</kbd> in the order of use, a navigation lock that moves the other pane with this one,
  and folder pairs that open together.
- **Columns and groups**: created, accessed, resolution, duration and Git status besides the usual
  ones; group the list by type, date, size or first letter.
- **Batch rename**: masks with counters, dates, folder names and values read from the files (EXIF
  date and camera, image size, song tags), find and replace with regular expressions, presets
  built in and of your own, and a live preview of every new name.
- **Advanced search**: names by words, wildcards or regular expression, text inside files, size,
  dates, type and folders to skip; searches can be saved.
- **Folder sync**: update, mirror or both ways between the two panes, with the plan shown before
  anything is written and what is removed sent to the trash.
- **Filter commands**: the filter box also takes `>command`, `/regex/`, `tag:` and more.
- **Your own commands** on the selection, with keys of your choice.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/rename.png" alt="Batch rename with EXIF date and camera tokens"><br><sub><b>Batch rename</b>: EXIF date and camera, with a live preview</sub></td>
    <td width="50%"><img src="docs/screenshots/search.png" alt="Advanced search with a regular expression and a minimum size"><br><sub><b>Advanced search</b>: regular expressions, size, dates, saved searches</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/sync.png" alt="Folder sync in mirror mode with the differences listed"><br><sub><b>Folder sync</b>: every change listed before it happens</sub></td>
    <td width="50%"><img src="docs/screenshots/transfer.png" alt="The transfer window with its speed chart"><br><sub><b>Transfers</b>: speed chart, ETA, pause and speed limit</sub></td>
  </tr>
</table>

## Features

| | |
|---|---|
| **Browse** | tabs (pinned, saved layouts), two panes, a list whose folders open in place as a tree, a grid with thumbnails, Miller columns, breadcrumbs or a typed path, history, natural sort, view and sort remembered for each folder |
| **Find** | fuzzy filter as you type, search in the subfolders, advanced search with regular expressions, text inside files, size and dates, saved searches |
| **Organize** | colour labels, tags, ratings and comments kept with the file, columns and grouping by them; select by pattern, select the differences between panes |
| **Servers** | SMB 2/3 with signing and encryption, SFTP (agent, keys, password, host keys pinned), MTP phones; saved connections sealed with AES-256-GCM; F4 opens ssh in an SFTP folder; files open where they are |
| **Transfers** | copy and move with reflink and `copy_file_range`, conflicts (ask, overwrite, skip, keep both, newer), pause, speed limit, xxh3 verification, a queue per disk and server that can be reordered |
| **Sync** | update, mirror or both ways between two folders, with the plan shown first; duplicate finder |
| **Rename** | in place, or many at once with a mask, EXIF and song tags, regex find and replace, case, presets, live preview; swaps and chains work |
| **Preview** | video and audio (libmpv), PDF pages (poppler), photos, text and code with syntax colours; a built-in editor |
| **Archives** | opened like folders, on servers too (zip, 7z, rar, tar.\*, iso, jar, cab), password protected ones included; compress to zip or tar.zst, extract through libarchive, unrar or 7-Zip |
| **Info** | size (folders on request), dates, permissions, owner, MIME type, EXIF, video and audio codecs, SHA-256 / SHA-1 / MD5 / XXH128 |
| **Space** | concentric rings of what takes room, hard links counted once, other mounts and read-only snapshots left out |
| **Desktop** | default applications and file types, `org.freedesktop.FileManager1` ("show in folder"), the Open and Save dialog of other applications (xdg-desktop-portal), terminal here, mount and eject drives, notifications |
| **Sidebar** | favorites, places, drives and connections reordered by dragging, renamed, hidden, with icons, colours and descriptions of their own |
| **Undo** | renames, new folders, moves, copies (to the trash) and deletions (restored from the trash) |

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/dual-pane.png" alt="Two panes: the thumbnail grid and the list"><br><sub><b>Two panes</b>: the grid with thumbnails beside the list</sub></td>
    <td width="50%"><img src="docs/screenshots/space.png" alt="Space analysis as concentric rings"><br><sub><b>Space analysis</b>: what fills a folder, at a glance</sub></td>
  </tr>
</table>

<sub>Screenshots from a demo home folder; photos from <a href="https://unsplash.com">Unsplash</a>.</sub>

## Install

**Arch Linux and derivatives**, from the AUR:

```sh
yay -S ryfile-bin    # the prebuilt release
yay -S ryfile-git    # built from the latest commit
```

**Any distribution**: each [release](https://github.com/rylos/ryfile/releases/latest) has a
tarball with the binary, the desktop file and the icon, and its `SHA256SUMS`:

```sh
tar xf ryfile-<version>-x86_64-linux.tar.gz
cd ryfile-<version>-x86_64-linux
sudo install -Dm755 ryfile /usr/local/bin/ryfile
sudo install -Dm644 ryfile.desktop /usr/local/share/applications/ryfile.desktop
sudo install -Dm644 ryfile.svg /usr/local/share/icons/hicolor/scalable/apps/ryfile.svg
```

**Optional helpers**, used when present:

- `mpv` (libmpv) plays video and audio in the quick look;
- `poppler` shows PDF pages and their thumbnails;
- `ffmpegthumbnailer` makes video thumbnails, `ffmpeg` reads codecs for the info panel;
- `libheif` opens HEIC photos;
- `udisks2` mounts and ejects drives;
- `unrar` and `7zip` open more archives; `bsdtar` from libarchive extracts everything else;
- `fuse3` gives each connection a local folder, for applications that need one;
- `libnotify` sends notifications when long transfers end.

To make it the default file manager, choose it under ☰ → **Default applications and file
types…** → File manager: ryfile takes `inode/directory` and `org.freedesktop.FileManager1`
(what browsers call to show a download in its folder). By hand:

```sh
xdg-mime default ryfile.desktop inode/directory
mkdir -p ~/.local/share/dbus-1/services
printf '[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec=/usr/bin/ryfile --dbus\n' \
  > ~/.local/share/dbus-1/services/org.freedesktop.FileManager1.service
```

### Open and save dialogs

ryfile can also be the Open and Save dialog of other applications. `ryfile --chooser` is a
file chooser for xdg-desktop-portal, which browsers and every Flatpak ask for their dialogs;
the packages install it, and it is used only when you choose it. On Hyprland, put this in
`~/.config/xdg-desktop-portal/hyprland-portals.conf` (on another desktop, in
`<desktop>-portals.conf`, with that desktop's own portal first):

```ini
[preferred]
default=hyprland;gtk
org.freedesktop.impl.portal.FileChooser=ryfile
```

Then `systemctl --user restart xdg-desktop-portal`. A dialog is then a ryfile window with one
pane and a bar along the bottom: the name to save under, the application's filters, Cancel and
the button that answers. <kbd>Enter</kbd> on a file or a double click picks it (saving: takes
its name), <kbd>Ctrl</kbd> <kbd>Enter</kbd> answers from anywhere, <kbd>Escape</kbd> or closing
the window cancels; saving over a file asks first. Applications need files on this computer: a
server's folder answers only through a share mounted here.

- The choices an application adds (an encoding, a check box) sit above the name; opening has
  "Open read-only".
- **Recent** in the sidebar lists the files used lately (`recently-used.xbel`, shared with
  GTK and KDE applications); the files a dialog answers with are added to it.
- <kbd>/</kbd> or <kbd>~</kbd> typed in the list (or <kbd>Ctrl</kbd> <kbd>L</kbd>) types a
  path, completed as you type. In the name to save under, a path ending in `/` goes to that folder.
- Choosing another filter while saving changes the name's extension to the filter's.
- Files dropped on the dialog are gone to: a folder opens, a file is selected in its folder.

Its windows have their own app id, `ryfile-chooser`: a window rule of the compositor on that
class floats them as dialogs. A dialog is attached to the window of the application that asked
(xdg-foreign on Wayland, a transient window on X11), and each application's dialog opens again
in its last folder, at its last size and with its last filter.

## Keyboard

| | |
|---|---|
| <kbd>Enter</kbd> · <kbd>Backspace</kbd> · <kbd>Alt</kbd> <kbd>←</kbd> <kbd>→</kbd> | open · parent folder · back and forward |
| letters · <kbd>/</kbd> or <kbd>Ctrl</kbd> <kbd>F</kbd> · <kbd>Ctrl</kbd> <kbd>Alt</kbd> <kbd>F</kbd> | jump to a name · filter · advanced search |
| <kbd>→</kbd> · <kbd>←</kbd> · <kbd>Ctrl</kbd> <kbd>1</kbd> <kbd>2</kbd> <kbd>3</kbd> | open · close a folder in place · list, grid, columns |
| <kbd>Space</kbd> · <kbd>I</kbd> · <kbd>#</kbd> · <kbd>V</kbd> | quick look · video details · audio track · subtitles |
| <kbd>Ctrl</kbd> <kbd>T</kbd> · <kbd>Ctrl</kbd> <kbd>W</kbd> · <kbd>Ctrl</kbd> <kbd>Tab</kbd> · <kbd>F3</kbd> · <kbd>Tab</kbd> | new tab · close tab · last used tab · two panes · the other pane |
| <kbd>Ctrl</kbd> <kbd>C</kbd> <kbd>X</kbd> <kbd>V</kbd> · <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>V</kbd> | copy, cut, paste · paste with verification |
| <kbd>F5</kbd> · <kbd>F6</kbd> (<kbd>Shift</kbd> to verify) | copy · move to the other pane |
| <kbd>F2</kbd> · <kbd>F7</kbd> · <kbd>Del</kbd> · <kbd>Shift</kbd> <kbd>Del</kbd> | rename (batch with several items) · new folder · trash · delete |
| <kbd>+</kbd> · <kbd>-</kbd> · <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>D</kbd> | select / deselect by pattern · select the differences between panes |
| <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>Y</kbd> · <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>L</kbd> | synchronize folders · lock the panes together |
| <kbd>Ctrl</kbd> <kbd>Z</kbd> · <kbd>Ctrl</kbd> <kbd>H</kbd> · <kbd>Ctrl</kbd> <kbd>I</kbd> · <kbd>F4</kbd> | undo · hidden files · info panel · terminal here |

<kbd>F1</kbd> shows them all. Drag and drop works with other applications too (which get a
copy); inside ryfile it moves on the same drive and copies to another; <kbd>Ctrl</kbd> copies,
<kbd>Shift</kbd> moves, <kbd>Alt</kbd> asks.

## More

- **Building**: Rust 1.90 or newer, `cargo build --release`, then
  `./packaging/install.sh "" /usr/local` as root. The settings live in
  `~/.config/ryfile/config.toml`; the tabs of the last session come back at the next start.
- **What changed**: [CHANGELOG](CHANGELOG.md).
- **Its sibling**: [**rynas**](https://github.com/rylos/rynas), a complete NAS on plain Debian,
  has the same file manager in the browser, on the NAS's own files.

## License

ryfile is **free software** under the [GNU AGPL v3.0 or later](LICENSE), like rynas, which it
shares code with. The file icons and colours come from [eza](https://github.com/eza-community/eza)
(MIT) and the [Symbols Nerd Font](https://github.com/ryanoasis/nerd-fonts) (MIT).

<p align="center"><sub>Made in Italy 🇮🇹</sub></p>
