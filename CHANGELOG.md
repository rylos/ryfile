# Changelog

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
