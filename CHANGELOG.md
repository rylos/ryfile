# Changelog

## 0.8.33 (2026-12-26)

- A move from a Windows share opens each file again before removing it: one that another program is still writing stays, also when the server lists it as it was before

## 0.8.32 (2026-12-25)

- A move to another disk or to a server removes the originals only once their copies are written on the disk, and only the files it copied: what was changed or added meanwhile stays, and is said
- An item that cannot be read (a folder without permission, a broken link towards a server) is an error, and its folder is not removed after a move
- A move into the same folder reached by another path (mounted twice, two connections to one server) leaves the file alone
- A file that appears at the destination during the copy is asked about, never replaced unasked
- A server that no longer answers stops the transfer with one error, and "Try again" covers all that was left; before, ryfile could close
- A write to a Windows share that failed could wait forever, and a share whose server went away held the transfer for a minute at each try: now it is told at once
- The saved connections: a damaged file is no longer taken for an empty list and overwritten, and two ryfile open together no longer undo each other's changes. Another host or port asks for the server's key again
- Copies keep tags, stars and comments, and the holes of sparse files; the text editor keeps tags and access lists, and saves through links
- The git badges run nothing that a repository names (monitors, hooks, filters); a repository with its own filters has no badges
- Moving into a folder already there on the same server renames the files instead of copying them
- The queue goes on past a transfer that waits for a paused one
- A drive that a transfer uses is not unmounted
- "Reset to defaults" keeps the icons of the folders, the saved searches, the presets, the layouts and the descriptions
- Icons follow the folders in a batch rename, and its undo
- An archive with a name that is not valid text is listed whole
- The player takes the audio and the subtitles in the language of the interface first

## 0.8.31 (2026-12-24)

- A transfer that is paused, or waits for an answer, leaves its disks to the ones after it: a question asked while nobody is there no longer stops the whole queue. It goes on at once when resumed or answered; what needs its files still waits for it
- Updated the libraries, with the security fixes of serde_json, url, curve25519-dalek and p521

## 0.8.30 (2026-12-22)

- A transfer waits for the ones before it that are still writing, moving or removing what it uses, whatever the disks and also through links: a copy of a copy is never taken halfway, and a file is not replaced while another transfer reads it. "Start now" and dragging do not put it before them
- A server is the same by name and by address, and a btrfs on several disks counts them all
- "Try again" on a move says which originals stay and why (changed since, or their copy is gone); it no longer leaves any behind on file systems with rounded dates or past 20,000 files
- Cancelling a transfer and its queue stops what waits first, so that nothing starts in between
- Fixed: a pipe copied to a server never ended; what failed was counted among the skipped too
- The window stays fast with thousands of files and errors

## 0.8.29 (2026-12-22)

- The transfer window says what is going on: the operation and the name on top (a long name is cut in the middle and keeps its extension), then where it comes from and where it goes, each on its own line with its server
- The time left and the time it ends are next to the percentage; the figures under the chart take one row
- Under them, in words, what the transfer is doing (copying, checking, waiting for the last writes, deleting the original, connecting again) and what comes after, with the item it is at when there are several
- It warns when the free space may not be enough, when no data has come for some seconds, and when the speed limit slows it down; a stalled transfer no longer shows its last speed and time left
- Transfers that use the same disk, server or USB drive wait for each other, the others run together (before, two at a time whatever they used); what deletes or moves items waits for the copies that still read them
- The transfer window lists what waits, with its size and the time it all takes: drag to change the order, start one at once, take one out; Cancel asks whether to stop the queue too
- The files of a transfer are listed one by one, with what each has come to; one that has not started can be skipped
- "Skip existing names without asking", for a long copy left alone: what was there already is noted in the list
- "Try again" repeats only what failed, each item in its place; for a move it then removes the originals. The errors can be saved as text or CSV
- Folders are copied in the order of the names
- In a low window the middle of the transfer window scrolls: Pause and Cancel stay in sight
- Fixed: the window grew wider when a name existed already; the bar stayed half full after a verified copy

## 0.8.28 (2026-12-21)

- About ryfile has the look of rynas's: the logo with the name and the version, the authors, and links with their icons to the project, the contributors, the issues and the license

## 0.8.27 (2026-12-21)

- README rewritten, with new high-resolution screenshots.
- Byte counts use the English thousands separator in English ("651,730 bytes").
- The video details name the codec and the container shortly ("H.264", "MP4").
- `mpv` is among the optional dependencies of the packages.

## 0.8.26 (2026-12-17)

- The folder sync window no longer widens as the mouse moves over it (its two paths were a few pixels wider than the room they had)

## 0.8.25 (2026-12-17)

- Quick look on videos: a ⓘ button (I) shows the technical details over the picture: hardware or software decoding (nvdec, vaapi…), codecs, size and pixel format, frame rate, bitrates, container, frames dropped, cache; HDR10 and HLG named
- Synchronize folders (≡ menu, the empty space's menu, Ctrl+Shift+Y, remappable as `sync` in `[keys]`): the active pane's folder with the other's, Update →, Mirror → or Both ↔ (the last mode is remembered); always in the menus, a toast says why when it cannot start (one pane, the same folder, one inside the other, an archive, a phone, a server's list of shares). Each copy is checked again right before it is written: what changed on either side since the comparison is skipped, never written over; a replaced file that cannot go to the trash is not replaced; nested folders and paths leading out of them are refused by the job too; not enough free space stops it before it starts. The rows show coloured badges (copy right, copy left, to the trash), the swap has its own icon. An hour of difference counts as the same date on Windows shares too (FAT and exFAT disks)
- A copy within one server stopped half way leaves no `.part` file behind

## 0.8.24 (2026-12-17)

- Quick look shows PDFs: every page, drawn by poppler as it comes into view, Ctrl+wheel and + − 0 zoom, the page in view at the bottom; the thumbnails and the info panel show the first page (needs poppler: pdftoppm, pdfinfo)
- Quick look on text: the mouse selects what is under it after scrolling (it was off by the lines scrolled)
- Quick look on videos: the audio track and the subtitles to choose (buttons by the volume, # and V), Italian then English first
- Batch rename: presets of its own (photos by date taken, music, numbers and dates before the name, spaces and underscores, brackets, case); a find or replace holding only spaces says so
- The info panel's button says what it does: Play for videos and songs, View for pictures, Preview for the rest
- Number fields are typed in, with the text cursor (no more dragging to change them)
- The closed filter box in a narrow bar shows its funnel alone, not under the subfolders toggle
- Commands in the filter box, as in Directory Opus: `>command` runs it in the folder (Enter in a terminal, Shift+Enter silently, with its exit status told), `]name` lists favorites, recent folders and subfolders to jump to (arrows, Enter), `/pattern/` filters with a regular expression (the box turns red when it is not valid), `*.mkv` with a glob, `=2*(3+4)` works out a sum (Enter copies it). Ctrl+Enter selects what the filter matches. Typing `>`, `]` or `=` in the list opens the box with it; the box's icon tells all this on hover
- Navigation lock (Ctrl+Shift+L, the lock in the toolbar of two panes, the menu), as in Directory Opus: the other pane follows into the same-named subfolder, up, back and forward, on servers too; where the folder is missing it stays and says so in its path bar. Folder pairs in Settings (e.g. `~/dev/app` ↔ a server's backup of it): “Open the paired folder” takes the other pane to the same place under the other side, by itself while the lock is on. The lock is kept per tab in the session
- More list columns, off by default (the header's right-click menu, Settings): Created, Accessed, Dimensions (pictures and videos), Duration (songs and videos), read in the background, and Git (M modified, A added, ? untracked, I ignored, from one `git status` per folder). Sortable by the dates, pixels and length
- Group by (the header's menu, the More menu, Sort by in the empty space's menu): kind, modified date (Today, Yesterday, This week…), size (Tiny to Huge) or first letter, in the list view; a click on a group's title folds it. Remembered for each folder with the view and sort
- Colour labels, tags and ratings on files, kept as KDE keeps them (Dolphin sees them too): in the context menu Label (seven colours), Tags… and Rating (0–5 stars) for the whole selection; Ctrl+Alt+1…7 toggle the labels, Ctrl+Alt+0 clears them. A coloured dot after the name in the list, grid and columns; the rating, tags and comment in the info panel (the stars clickable); `tag:name` in the filter box. Local files only
- Info panel: the picture grows with the panel (now up to half the window) and takes the shape of the photo or video, sharper when wide; ▶ plays a video or a song inside the panel with small controls (as in Dolphin); Preview, Open and Edit buttons next to Copy path
- Layouts, as Directory Opus's: ≡ › Layouts › Save layout… keeps the open tabs under a name (their panes, folders, views and sort, the pinned ones, the tab shown); a click on a layout opens it in place of the tabs, “Reopen previous tabs” brings those back. Rename and delete on the layout's row. Folders on a server connect again
- Ctrl+Tab goes by the order of use: held, a list of the tabs (last used first) shows in the middle, Tab and Shift+Tab move in it, letting go of Ctrl shows the tab; a quick Ctrl+Tab goes back to the tab before. Ctrl+PgDn/PgUp go along the bar
- Pinned tabs (right click on a tab › Pin tab): first in the bar, a pin in place of the close button, not closed by Ctrl+W or a middle click until unpinned; kept in the session and the layouts
- Batch rename (F2 on several items): Find can be a regular expression (Replace with uses $1 and ${name}), with an Ignore case box; an invalid one says why under the field. The name takes the files' details: [exif_date] [exif_time] [camera] [width] [height] of photos and videos, [artist] [album] [title] [track] of songs (read on a thread, ffprobe for the tags), also [date] [time] [n] for [D] [T] [C]. Names taken or given twice are red in the list and block the rename. The settings can be saved as presets, picked from a drop-down, deleted
- Advanced search (Ctrl+Alt+F, the magnifier in the filter box, or the menu): the name by words, wildcards or a regular expression, the text inside the files (binary files and files over a size skipped), size, date (today, last 7 or 30 days, this year, between two dates), files or folders, folders to skip, hidden files. Searches can be saved under a name. Results stream into the pane as the subfolder search's do, Esc stops; on servers name, size and date only
- Commands of your own (Settings → Commands), as Directory Opus's buttons: a name, a shell line run in the folder on the selected items (%f their paths, %F the first, %n their names, %d the folder, %D the other pane's, %% a %), an icon, a key, in the menu of the items or of the folder, in a terminal or not, the folders reloaded at the end. A key already in use is said. Only in folders of this computer. The keys of the main actions (copy, cut, paste, rename, new folder and file, trash, terminal, dual pane, quick preview, filter, search of the subfolders) change in config.toml's `[keys]`, e.g. `rename = "Ctrl+R"`; the Shortcuts page lists them
- Videos and songs play inside the quick look (Space), drawn by the system libmpv (loaded only when needed; without it, their facts as before). Controls under the picture: play/pause, the time, a seek bar, the volume (kept for the next file), full screen. Keys: Space or K pause, Shift+←/→ 5 s, J/L 10 s, M mute, F full screen; a click on the picture pauses, a double click fills the screen. Files on servers play where they are, songs show their tags

## 0.8.23 (2026-12-16)

- Ctrl+V with an image on the clipboard (a screenshot, an image copied in a browser) saves it as a file in the folder, with the extension of its type (PNG, JPEG, WebP…): its name is asked first. On a server too (Wayland)
- The Owner column shows user:group, the group dimmer; in a narrow column the user alone, then cut short with “…”
- A narrow pane first makes the Owner and Kind columns narrower, then hides the columns starting from Kind (the icon already tells it): the owner stays longer
- A right click on the list's header shows or hides the columns, as in Settings

## 0.8.22 (2026-12-10)

- Deleting files in the trash (Delete) no longer closes ryfile: the new, shorter list was read with the rows of the old one

## 0.8.21 (2026-12-10)

- The chart of a transfer moves at 30 frames a second, not at the screen's rate: on a 144 Hz screen the window was drawn again 144 times a second, half a core for the whole copy

## 0.8.20 (2026-12-10)

- The numbers of a transfer (percentage, data, speed, the panel's card, the chart's tip) have digits all as wide, as rynas's `tabular-nums`: they no longer shake while they change

## 0.8.19 (2026-12-10)

- Files dragged out are handed to the system as soon as the drag starts, as Dolphin does: a window over ryfile (Telegram) takes them, where before the pointer had to leave ryfile's window

## 0.8.18 (2026-12-10)

- The filter box looks like SynoFile's: the same subfolder icon and colours, “Cerca in” names the folder itself, and the text sits in the middle of the box as the icons do (it was 3 px high)
- An empty filter box closes when you click elsewhere, instead of keeping its cross

## 0.8.17 (2026-12-10)

- The filter box has an icon that lights the search of the subfolders, as in SynoFile and rynas: lit, what is typed is searched for after a short pause (Enter at once), and Esc puts it out; it was only Enter. The text of the box no longer moves when the cursor is in it
- The speed limit menu of a transfer is as wide as its longest choice: “Nessun limite” was cut
  short

## 0.8.16 (2026-12-09)

- The numbers of a transfer change at the same pace in its window and in the transfers panel:
  with each new measurement, four times a second (the window held them for 600 ms, so the two
  showed different figures)

## 0.8.15 (2026-12-09)

- **Room beside the rows of the list**, as in Dolphin: an empty strip on the left and on the right
  where a selection rectangle starts and a right click opens the folder's menu, also when the
  list is long and leaves no space below
- **A tab on a server says so**: the connection's icon in place of the folder's, and its name after
  the folder's where there is room (“go · pc-work”); the tooltip shows the address
- SFTP: a request sent in the instant the connection drops fails at once, instead of after a
  minute (the last step of an upload could have waited for an hour)

## 0.8.14 (2026-12-08)

- **The selection rectangle selects as it is dragged**: the items it covers light up at once, in
  the list, the grid and the columns; they showed only once the button was released

## 0.8.13 (2026-12-08)

- **A film on a server opens in the player again**: with shared-mime-info 2.5 an .mkv is
  `video/matroska`, while players and `mimeapps.list` still say `video/x-matroska`; ryfile found
  no application and the browser asked where to save the file. A type's old and new names now
  count as one, also in the file associations, and a file on a server never goes to the browser
  for want of an application
- The Open and Save dialogs no longer crash while closing on Wayland (the answer had already been
  given: only a crash report was left behind)

## 0.8.12 (2026-12-08)

- **Files dragged to and from other applications on Wayland**: out of the window to attach them
  in Telegram, a mail or a browser, the icon and the name following the pointer; only a copy is
  offered, so no application can take the files away. Files on a server go out too, through the
  connection's local folder (needs `fuse3`). Files dragged in from other applications are copied
  (Shift moves them) to the folder, tab or place under the pointer
- **What a drop will do is said while the files are held there**: “Copy to”, “Move to” or “Move
  to trash” at the bottom of the pane, following Ctrl, Shift and Alt

## 0.8.11 (2026-12-08)

- **Ctrl+C and Ctrl+X in the text fields** (the path bar, the filter, the dialogs) reach the
  system clipboard: the text stayed inside ryfile, on Wayland and on X11

## 0.8.10 (2026-12-07)

- **Lines in the tree**: in the list, thin lines join the items of a folder to each other and
  to the arrows of the folders opened in place, as in Dolphin

## 0.8.9 (2026-12-07)

- **The list's columns can be resized**: drag the edge before a column's title, the name takes
  or gives the room (it always keeps 150 px); a double click on the edge gives the column its
  own width back. The widths are remembered
- A column is never narrower than its title unless made so: "Dimensione" was cut short

## 0.8.8 (2026-12-07)

- The sidebar's button in the tab bar is back where it was: centred on the tabs' titles its
  lit box sat on the bar's line

## 0.8.7 (2026-12-07)

- The tab bar's buttons (sidebar, new tab, transfers, menu, close) are centred on the tabs'
  titles: they sat 2.5 px higher

## 0.8.6 (2026-12-06)

- **Narrow windows keep the files usable**: below about 420 px for the files the info panel
  steps aside, then the sidebar, and they come back when the window widens (the settings stay
  as they are); the panel's button brings it back by moving the other one aside. Before, the
  path bar could vanish under the info panel
- **The path always shows the folder you are in**, its name cut short when it does not fit;
  the **…** before it is a menu of the folders above. The view buttons go into the » menu
  before the path gets too short to read
- Open and Save dialogs open at the main window's size (1200×760), with room for the path
- A folder's arrow follows the dialog's filter: a folder holding only PDFs has none while web
  pages are asked for (it opened on nothing)

## 0.8.5 (2026-12-06)

- **Open and Save dialogs for other apps**: `ryfile --chooser` is a file chooser for
  xdg-desktop-portal (Firefox, Chromium, every Flatpak; opt-in, see the README), with the best
  of GTK, KDE, Nautilus, Folio, Windows and macOS:
  - attached to the window of the app that asked (xdg-foreign on Wayland, transient and modal
    on X11); several apps can each have one open at once, every dialog its own process
  - each app's dialog reopens in the folder it last answered in, at its size, with its filter
  - the app's own choices (an encoding, a check box), "Open read-only", the app's filters
    (globs and MIME types); choosing another filter while saving changes the extension
  - **Recent** files (`recently-used.xbel`, shared with GTK and KDE, the answers added to it)
  - a path typed with completion (<kbd>/</kbd>, <kbd>~</kbd> or Ctrl+L; Tab completes); in the
    name to save under, `~/`, `../` or `Documents/` go there
  - New folder (Ctrl+Shift+N), hidden files (Ctrl+H), Space preview, files dropped on the
    dialog are gone to, Alt+N goes to the name, a Replace prompt when saving over a file
  - choosing a folder lists folders, "Show files" adds the files greyed
- **Spring-loaded folders**: files held over a folder (list, grid, columns, sidebar) blink it
  twice and open it after 0.7 s, to be dropped deeper, as in Finder
- A folder chosen together with items inside it (search results) is now copied, moved,
  compressed or trashed once: the items inside were done a second time, or failed
- Drop-down menus shorten a long choice with an ellipsis instead of growing past the window

## 0.8.4 (2026-12-05)

- **Copy path** (info panel, menus, sidebar) reaches the clipboard every time on Wayland: two
  copies of it raced and at times the paste got neither; the info panel's button now says
  "Copied" as the menus do

## 0.8.3 (2026-12-03)

- **Copies within one SMB share are done by the server** (copychunk, as Windows and macOS):
  the data never crosses the network, and on a btrfs share it is a clone (12.9 GB in half a
  second on a Synology); a server that cannot, or a copy between two shares, goes the usual way
- **Info panel for videos on servers**: codecs and audio tracks came after 8 s or not at all
  for some files (an MKV with its index at the end); now in a fraction of a second
- **No arrow on empty folders** in the list, as Dolphin: each folder shown is counted in the
  background (hidden files only when they are shown), servers included
- Transfers: a **"Close when done"** box in the transfer window, its starting value in Settings
  (on by default); the window closes by itself only when the copy ends without errors
- Transfer cards in the drawer: the tile, title and state chip centred on one line, the title
  using all the room left, as rynas's
- Fixed a crash when dual pane was turned off from a pane's own button or » menu (the right
  pane was still drawn after it had been closed); the pane whose button is clicked stays, as rynas's

## 0.8.2 (2026-12-03)

- **Toolbar on narrow windows**: what does not fit goes into a **»** menu, as Dolphin's (hidden
  files, dual pane and info panel first, then the views) instead of disappearing
- **Files being written show as `<name>.part`**, visible next to the target, as Dolphin's: copies,
  transfers with servers and saves through the connection folder; removed when the operation
  fails, and a leftover from a crash is written over by the next copy of the same file

## 0.8.1 (2026-12-03)

### Servers

- **Every connection has a local folder** at `$XDG_RUNTIME_DIR/ryfile/<connection>/` (FUSE,
  as Dolphin's kio-fuse, without libfuse, gvfs or root): F4 opens a terminal there on SMB
  shares and phones, files on servers open in any program straight from the server
- Saving through that folder is atomic: the file goes to a hidden part next to it and replaces
  the original in one step, so a dropped connection never leaves a truncated file; on SFTP the
  permissions are kept and `chmod` reaches the server
- Devices: the shares of a server saved as a connection stay under the connection
- An SMB share mounted under another name of the server (cifs `addr=`) is found for F4 and
  opening

### Interface

- A **+ button** in each pane's toolbar, as rynas and SynoFile: new folder, new file, new tab,
  for when no empty space is left to right-click; **Shift+F7** makes a new file
- Trash: "Empty the trash" disabled when it is empty, outline icons for empty and full on the
  tab and the path bar too, its row lined up with the folders'
- The status bar's selection size follows which items are selected, not only how many
- Read-only archive in the warning colour, as SynoFile; menu rows as wide as the widest
- Copies from the info panel reach the Wayland clipboard; Esc closes About

## 0.8.0 (2026-12-02)

The port of rynas's File is complete: servers, archives, the sidebar, the tools and the look.
The version jumps to 0.8 to say how close to 1.0 it is.

### Servers

- **SMB 2/3** (signing, encryption; Windows, Samba, Synology), **SFTP** (ssh-agent, the keys and
  aliases of `~/.ssh/config`, password, a key of its own; host keys pinned on first use) and
  **MTP** phones and cameras: rynas's clients, in pure Rust, without gvfs, kio or FUSE
- Browsed, previewed and copied to and from like local folders; connections saved sealed with
  AES-256-GCM, renamed, edited, reordered, with an icon, a colour and a description of their own
- A connection opens in place in the sidebar: an SMB server's shares with their comments
- Files open where they are: sound and video play over a loopback stream with byte ranges (the
  player seeks, nothing is fetched first), an SMB share mounted on the computer (cifs, gvfs,
  autofs) opens from its path there
- F4 on a server, as in Dolphin: ssh into the folder (SFTP), the mounted share (SMB)
- The info panel reads the EXIF of photos and the tracks of videos and songs on servers too
- `smb://`, `sftp://` and `\\server\share` addresses on the command line and in the path bar

### Archives

- Opened like folders, as in rynas: zip, 7z, rar, tar.\*, iso, jar, cab, on servers too;
  read only, with quick preview, open, copy out (F5, Ctrl+C, dragging) as an extraction job
- Password-protected archives: asked when browsing, opening or extracting (kept in memory only,
  never on a command line); a wrong one asks again
- `ryfile file.zip` opens the archive; tar.zst compression

### Desktop

- **One ryfile in memory**, as Dolphin: windows open in ~7 ms instead of ~0.3 s; a new build
  takes over from the old one by itself
- **Default file manager**: `org.freedesktop.FileManager1` served by `ryfile --dbus` ("show in
  folder" of browsers), `file://` URIs from the desktop file
- **Default applications and file types**, as KDE's two settings pages (mimeapps.list, the
  terminal, user MIME types)
- **Interface in English and Italian** (rynas's terms)
- Native Wayland: Ctrl+C/X/V work whatever the clipboard holds; a close button in the tab bar on
  compositors that draw no title bar (Hyprland, sway, niri…)

### Sidebar, tabs, menus

- Favorites, places, drives, connections and sections reordered by dragging (with the insertion
  line), renamed, hidden and shown again; favorites removed; GTK bookmarks kept in step
- Descriptions under sidebar items, section titles renamed, drives' menus (copy path, unmount,
  eject)
- Tabs reordered by dragging; context menus in rynas's and SynoFile's shared order, with icons,
  and separators only between rows

### Views and tools

- Folders open in place in the list, Miller columns, view and sort remembered per folder
- Quick look as rynas's, with selectable and copyable text; folder icons chosen by hand; HEIC
- A built-in editor in micro's manner (context menu Edit) with a toolbar
- Duplicate finder, synchronization of the two panes, checksum compare, network paths
- Transfer window with rynas's speed chart and figures

### Look

- rynas's look throughout: dialogs, sidebar, tab bar, toolbars, status bar, settings, toasts,
  rynas's line icons and fonts (Inter, JetBrains Mono), crisper text
- SynoFile's credits at the foot of the settings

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
