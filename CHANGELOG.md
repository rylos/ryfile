# Changelog

## 0.1.1 (2026-12-02)

Fixes from a full code review of 0.1.0.

### Data safety

- **Overwrite** of a folder now sends the old folder to the trash instead of deleting it, and is refused when that folder holds the item being copied or moved (0.1.0 could delete the source)
- **Batch rename**: a rename that fails halfway no longer puts a file back over a name another item just took; it stays under its parking name and the error says so
- **Extract here** goes through a hidden staging folder: existing files are never overwritten, a taken name keeps both
- **Moves to another drive** write the copy to disk (fsync) before deleting the original, and are no longer offered for undo (the originals are gone)
- Partial files of two transfers in the same folder can no longer collide; a folder can no longer be copied into itself through a symbolic link
- Paste from the X11 clipboard takes only file:// URIs, never a path copied as text from a terminal
- An unreadable config file is kept as `config.toml.bad` instead of being replaced by the defaults

### Fixes

- Reload (Ctrl+R, undo, restore, empty trash) no longer appends the folder to itself
- Shortcuts with Shift work: Shift+arrows, Shift+Home/End and Shift+PgUp/PgDn extend the selection; Ctrl+Shift+T, Ctrl+Shift+Tab, Ctrl+Shift+I and Ctrl+Shift+D do what they say; F5 and Shift+F5 work in dual pane
- Esc closes the context menu, and the keyboard no longer acts behind it, behind a dialog or behind the settings
- A cut cancelled with Esc, or already pasted, is not pasted again from the Wayland clipboard
- Crash with some names in the filter (“İ”) and with a backwards range in a rename mask
- Drives and trash folders with accented names (mountinfo escapes) are found again
- Files dropped from other applications land in the pane under the pointer
- Nothing can be dragged out of the trash by mistake
- The rename box confirms when it loses the focus, in either pane
- Clicking the filter or a view button of a pane makes it the focused one; the middle-click preview walks the right list
- Checksums of a file that cannot be read to the end are an error, not a wrong hash; the total of a selection follows the selection
- Thumbnails are checked against Thumb::MTime (a file replaced by an older one), private (0600), and at most 600 stay in video memory
- Open with: codes inside a word (`--file=%f`), `%c`, `%i`, `Hidden=true` entries and links in the applications folders
- The rubber band also deselects when it shrinks; select differences ignores hidden and filtered items

### Speed

- Sorting computes each name's key once instead of at every comparison
- Drives, their usage, bookmarks and the trash are read on a background thread; mount, unmount and empty trash too: a lost network share never freezes the window
- No per-frame walk over the entries for the status bar and the info panel; the folder watcher is kept across reloads and slows down for a folder that keeps changing
- Closing the window while transfers run asks first

## 0.1.0 (2026-12-02)

First release: the rynas file manager on the Linux desktop, in pure Rust.

### New in 0.1

- **Tabs and dual pane**, list and grid with thumbnails (the shared freedesktop cache), breadcrumbs or a typed path (Ctrl+L)
- **eza icons and colours** for names, permissions, sizes and dates
- **Fuzzy filter** as you type; **search in the subfolders** (Enter in the filter); **flat view** (Ctrl+Shift+F)
- **Transfers** with reflink and `copy_file_range`: a window with speed chart, ETA, pause, speed limit, conflicts side by side and xxh3 verification
- **Freedesktop trash** on every drive: move, browse, restore, delete, empty
- **Batch rename** with masks, find and replace, case and preview
- **Zip** compression and **extraction** of zip, 7z, rar, tar.\*, iso
- **Quick preview** (Space) of photos and of code with syntax colours
- **Info panel**: dates, permissions, owner, MIME type, EXIF, codecs, checksums
- **Space analysis** in concentric rings
- **Undo** (Ctrl+Z) of renames, new folders, moves, copies and deletions
- **Desktop integration**: open with, terminal here, drives mounted and ejected with udisks, GTK bookmarks, the Wayland clipboard shared with other file managers, notifications
