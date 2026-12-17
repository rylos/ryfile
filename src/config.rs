//! Preferences and the session, in ~/.config/ryfile/config.toml.

use crate::fsx::SortKey;
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ThemeChoice {
    Dark,
    Light,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ViewMode {
    List,
    Grid,
    /// Miller columns: the folders above on the left, the one under the cursor on the right
    Columns,
}

/// The size of the list's text (rynas's "Text size").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum TextSize {
    Small,
    Normal,
    Large,
}

/// The height of the list's rows (rynas's "Row density").
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Density {
    Compact,
    Normal,
}

/// What the first window opens: the tabs of the last session, the home folder or the
/// chosen folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum StartIn {
    Last,
    Home,
    Folder,
}

/// Where a new tab (Ctrl+T, the + of the tab bar) opens.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum NewTabIn {
    Current,
    Home,
    Folder,
}

/// How the list view puts its items in groups, each under a title row (Directory Opus's
/// "Group by").
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum GroupBy {
    #[default]
    None,
    Kind,
    Modified,
    Size,
    Letter,
}

impl GroupBy {
    pub const ALL: [GroupBy; 5] = [GroupBy::None, GroupBy::Kind, GroupBy::Modified, GroupBy::Size, GroupBy::Letter];

    pub fn label(self) -> &'static str {
        match self {
            GroupBy::None => tr("None"),
            GroupBy::Kind => tr("Kind"),
            GroupBy::Modified => tr("Modified"),
            GroupBy::Size => tr("Size"),
            GroupBy::Letter => tr("First letter"),
        }
    }
}

/// The view and sort remembered for one folder ("Remember view and sort for each folder").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FolderView {
    pub path: String,
    pub view: ViewMode,
    pub sort: SortKey,
    pub ascending: bool,
    #[serde(default)]
    pub group: GroupBy,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Conflict {
    Ask,
    Overwrite,
    Skip,
    Rename,
    Newer,
}

impl Conflict {
    pub fn label(self) -> &'static str {
        match self {
            Conflict::Ask => tr("Ask"),
            Conflict::Overwrite => tr("Overwrite"),
            Conflict::Skip => tr("Skip"),
            Conflict::Rename => tr("Keep both"),
            Conflict::Newer => tr("Replace if newer"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// the interface language: "en" or "it"
    pub language: String,
    pub theme: ThemeChoice,
    pub ui_scale: f32,
    pub show_hidden: bool,
    pub hidden_last: bool,
    pub folders_first: bool,
    pub single_click: bool,
    pub confirm_delete: bool,
    pub icons: bool,
    pub colors: bool,
    pub binary_sizes: bool,
    pub full_dates: bool,
    pub col_size: bool,
    pub col_modified: bool,
    pub col_kind: bool,
    pub col_perms: bool,
    pub col_owner: bool,
    /// birth time (statx), last access, width × height of pictures and videos, length of
    /// songs and videos, the file's state in its git work tree
    pub col_created: bool,
    pub col_accessed: bool,
    pub col_dims: bool,
    pub col_duration: bool,
    pub col_git: bool,
    /// the widths given to the list's columns by dragging their edges, by `Col::key`
    pub col_widths: std::collections::BTreeMap<String, f32>,
    pub view: ViewMode,
    pub grid_size: f32,
    pub sort: SortKey,
    pub ascending: bool,
    /// the grouping last used (the folders' own ones are in `folder_views`)
    pub group_by: GroupBy,
    pub conflict: Conflict,
    pub sidebar: bool,
    pub sidebar_width: f32,
    pub info_panel: bool,
    pub thumbnails: bool,
    pub terminal: String,
    pub start_in: StartIn,
    pub new_tab_in: NewTabIn,
    /// the folder of "the chosen folder" (start and new tabs)
    pub start_folder: PathBuf,
    /// in the list view an arrow opens a folder in place
    pub expand_folders: bool,
    /// view and sort remembered for each folder, else the last ones used apply to all
    pub per_folder: bool,
    /// the folders' own views and sorts, the latest last
    pub folder_views: Vec<FolderView>,
    /// "3 h ago" instead of the date, for the last week
    pub relative_dates: bool,
    /// today's dates in the accent colour
    pub today_highlight: bool,
    /// system folders (lost+found, $RECYCLE.BIN, .Trash-1000…) in gray
    pub grey_system: bool,
    pub text_size: TextSize,
    pub density: Density,
    /// j/k move, h goes up, l opens, gg and G
    pub vim_keys: bool,
    /// the Favorites section of the sidebar
    pub show_favorites: bool,
    /// one ryfile stays in memory after its window closes: the next one opens at once
    pub stay_in_memory: bool,
    pub favorites: Vec<PathBuf>,
    /// the names given to ryfile's favorites (Rename…), by folder
    pub favorite_labels: std::collections::BTreeMap<PathBuf, String>,
    /// the order of the favorites and the GTK bookmarks shown with them, once dragged
    pub favorites_order: Vec<PathBuf>,
    /// the order of the sections of the sidebar, once dragged: "favorites", "places",
    /// "drive:<mount>", "devices", "connections"
    pub sidebar_order: Vec<String>,
    /// the sections hidden (the same keys; favorites follow `show_favorites`)
    pub hidden_sections: Vec<String>,
    /// the names given to the sections' titles (Rename…), by key; the drive's or the
    /// translated name when none
    pub section_labels: std::collections::BTreeMap<String, String>,
    /// the descriptions shown under items of the sidebar (rynas's share descriptions), by
    /// path: a folder's, a drive's mount point, a connection's root (`/:<id>`)
    pub descriptions: std::collections::BTreeMap<String, String>,
    /// the places hidden and their order: "home", "trash", "root", an XDG folder's path
    pub hidden_places: Vec<String>,
    pub places_order: Vec<String>,
    pub notify: bool,
    /// the transfer chart against time instead of progress
    pub xfer_axis_time: bool,
    /// opens the transfer window for a copy that is still running after a second
    pub open_transfer_window: bool,
    /// the transfer window closes by itself when its copy ends without errors (the starting
    /// value of its "Close when done" box)
    pub close_transfer_window: bool,
    /// bytes per second for new transfers, 0 = no limit
    pub speed_limit: u64,
    pub session: Vec<SessionTab>,
    pub session_current: usize,
    /// the named layouts: sets of tabs saved by hand (Save layout…)
    pub layouts: Vec<Layout>,
    /// the tabs open before the last layout was opened (Reopen previous tabs)
    pub layout_before: Option<Layout>,
    /// folders linked two by two (link.rs): a pane in one, the other to the same place in
    /// the other
    pub folder_pairs: Vec<FolderPair>,
    /// folder icons chosen by hand (iconpick.rs): by path and by name
    pub folder_icons: crate::iconpick::FolderIcons,
    /// the batch rename's saved settings
    pub rename_presets: Vec<crate::rename::Preset>,
    /// the advanced search's criteria saved under a name
    pub saved_searches: Vec<crate::search::SavedSearch>,
    /// the user's commands, in the menus and on their keys (usercmd.rs)
    pub commands: Vec<crate::usercmd::UserCommand>,
    /// the keys of the main actions by their id ("rename" = "Ctrl+R"), over the defaults
    pub keys: std::collections::BTreeMap<String, String>,
    /// the mode of the folder synchronization last compared with
    pub sync_mode: crate::tools::sync::Mode,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionTab {
    pub left: PathBuf,
    pub right: Option<PathBuf>,
    #[serde(skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// the pane with the keyboard (layouts)
    #[serde(skip_serializing_if = "is_zero")]
    pub focus: usize,
    /// each pane's view and sort (layouts; the session's tabs take the settings')
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<PaneView>,
    /// the navigation lock: the other pane follows the moves (link.rs)
    #[serde(skip_serializing_if = "is_false")]
    pub lock: bool,
}

/// A pane's view and sort, kept in a layout.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaneView {
    pub view: ViewMode,
    pub sort: SortKey,
    pub ascending: bool,
}

/// A named set of tabs (Directory Opus's layouts): their panes, which one is shown.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub name: String,
    pub current: usize,
    pub tabs: Vec<SessionTab>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Two folders linked (link.rs), as written in the settings: paths, `~/…` or `/:<conn id>/…`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FolderPair {
    pub left: String,
    pub right: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            language: "en".into(),
            theme: ThemeChoice::Dark,
            ui_scale: 1.0,
            show_hidden: false,
            hidden_last: false,
            folders_first: true,
            single_click: false,
            confirm_delete: true,
            icons: true,
            colors: true,
            binary_sizes: false,
            full_dates: false,
            col_size: true,
            col_modified: true,
            col_kind: false,
            col_perms: true,
            col_owner: false,
            col_created: false,
            col_accessed: false,
            col_dims: false,
            col_duration: false,
            col_git: false,
            col_widths: Default::default(),
            view: ViewMode::List,
            grid_size: 96.0,
            sort: SortKey::Name,
            ascending: true,
            group_by: GroupBy::None,
            conflict: Conflict::Ask,
            sidebar: true,
            sidebar_width: 210.0,
            info_panel: false,
            thumbnails: true,
            terminal: String::new(),
            start_in: StartIn::Last,
            new_tab_in: NewTabIn::Current,
            start_folder: PathBuf::new(),
            expand_folders: true,
            per_folder: false,
            folder_views: Vec::new(),
            relative_dates: false,
            today_highlight: false,
            grey_system: true,
            text_size: TextSize::Normal,
            density: Density::Normal,
            vim_keys: false,
            show_favorites: true,
            stay_in_memory: true,
            favorites: Vec::new(),
            favorite_labels: Default::default(),
            favorites_order: Vec::new(),
            sidebar_order: Vec::new(),
            hidden_sections: Vec::new(),
            section_labels: Default::default(),
            descriptions: Default::default(),
            hidden_places: Vec::new(),
            places_order: Vec::new(),
            notify: true,
            xfer_axis_time: false,
            open_transfer_window: true,
            close_transfer_window: true,
            speed_limit: 0,
            session: Vec::new(),
            session_current: 0,
            layouts: Vec::new(),
            layout_before: None,
            folder_pairs: Vec::new(),
            folder_icons: Default::default(),
            rename_presets: Vec::new(),
            saved_searches: Vec::new(),
            commands: Vec::new(),
            keys: Default::default(),
            sync_mode: Default::default(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".config")).join("ryfile")
}

pub fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".cache"))
}

/// Where ryfile keeps what it learns rather than what the user sets: ~/.local/state/ryfile.
pub fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".local/state")).join("ryfile")
}

pub fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".local/share"))
}

impl Config {
    pub fn load() -> Config {
        let path = config_dir().join("config.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text)
                .map(|mut c: Config| {
                    // the older "reopen the tabs of the last session" switch
                    if !text.contains("start_in") && text.lines().any(|l| l.replace(' ', "") == "restore_session=false") {
                        c.start_in = StartIn::Home;
                    }
                    c
                })
                .unwrap_or_else(|e| {
                    // kept aside, so that the next save does not throw away favorites and tabs
                    let bad = path.with_extension("toml.bad");
                    eprintln!("ryfile: {}: {e}; using the defaults, the file is kept as {}", path.display(), bad.display());
                    let _ = std::fs::rename(&path, &bad);
                    Config::default()
                }),
            Err(_) => Config::default(),
        }
    }

    /// The chosen folder of the start and new tabs settings; home when unset or gone.
    pub fn chosen_folder(&self) -> PathBuf {
        let p = &self.start_folder;
        if !p.as_os_str().is_empty() && (crate::vfs::is_remote(p) || p.is_dir()) { p.clone() } else { crate::fsx::home() }
    }

    /// Keeps `layout`, in place of the one with its name if there is one.
    pub fn put_layout(&mut self, layout: Layout) {
        match self.layouts.iter_mut().find(|l| l.name == layout.name) {
            Some(l) => *l = layout,
            None => self.layouts.push(layout),
        }
    }

    /// Gives the layout `from` the name `to`; false when another one has it already.
    pub fn rename_layout(&mut self, from: &str, to: &str) -> bool {
        if from != to && self.layouts.iter().any(|l| l.name == to) {
            return false;
        }
        if let Some(l) = self.layouts.iter_mut().find(|l| l.name == from) {
            l.name = to.to_string();
        }
        true
    }

    pub fn save(&self) {
        if READ_ONLY.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let dir = config_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(text) = toml::to_string_pretty(self) {
            let tmp = dir.join(".config.toml.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join("config.toml"));
            }
        }
    }
}

/// Set in the file chooser's process (chooser.rs): it reads the settings but never writes
/// them, so that a dialog cannot put back an older copy over what the ryfile in memory saved.
static READ_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Makes `Config::save` do nothing in this process.
pub fn set_read_only() {
    READ_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// GTK bookmarks, shared with the other file managers: `file:///path Label`.
pub fn gtk_bookmarks() -> Vec<(PathBuf, String)> {
    std::fs::read_to_string(crate::sideorder::bookmarks_file()).map(|t| crate::sideorder::parse_bookmarks(&t)).unwrap_or_default()
}

/// The XDG user folders (user-dirs.dirs): Desktop, Documents, Downloads…
pub fn user_dirs() -> Vec<(String, PathBuf)> {
    let home = crate::fsx::home();
    let mut map = std::collections::HashMap::new();
    if let Ok(text) = std::fs::read_to_string(home.join(".config/user-dirs.dirs")) {
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let v = v.trim().trim_matches('"').replace("$HOME", &home.to_string_lossy());
                map.insert(k.trim().to_string(), PathBuf::from(v));
            }
        }
    }
    let mut out = Vec::new();
    for (key, label, fallback) in [
        ("XDG_DESKTOP_DIR", "Desktop", "Desktop"),
        ("XDG_DOCUMENTS_DIR", "Documents", "Documents"),
        ("XDG_DOWNLOAD_DIR", "Downloads", "Downloads"),
        ("XDG_MUSIC_DIR", "Music", "Music"),
        ("XDG_PICTURES_DIR", "Pictures", "Pictures"),
        ("XDG_VIDEOS_DIR", "Videos", "Videos"),
    ] {
        let p = map.get(key).cloned().unwrap_or_else(|| home.join(fallback));
        if p != home && p.is_dir() {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| label.into());
            out.push((name, p));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_fields_round_trip_and_old_files_load() {
        // a config written before the labels and the orders: the defaults
        let old: Config = toml::from_str("favorites = [\"/home/u/Work\"]\nshow_favorites = true\n").unwrap();
        assert_eq!(old.favorites, [PathBuf::from("/home/u/Work")]);
        assert!(old.favorite_labels.is_empty() && old.sidebar_order.is_empty() && old.hidden_places.is_empty());
        let mut c = Config::default();
        c.favorites.push(PathBuf::from("/home/u/My Docs"));
        c.favorite_labels.insert(PathBuf::from("/home/u/My Docs"), "Carte".into());
        c.sidebar_order = vec!["connections".into(), "drive:/run/media/u/USB".into()];
        c.hidden_places = vec!["trash".into()];
        let back: Config = toml::from_str(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(back.favorite_labels.get(std::path::Path::new("/home/u/My Docs")).map(String::as_str), Some("Carte"));
        assert_eq!(back.sidebar_order, c.sidebar_order);
        assert_eq!(back.hidden_places, c.hidden_places);
    }

    #[test]
    fn layouts_round_trip() {
        let mut c = Config::default();
        let tab = |l: &str, r: Option<&str>| SessionTab { left: l.into(), right: r.map(PathBuf::from), ..Default::default() };
        c.session = vec![tab("/home/u", None), SessionTab { pinned: true, ..tab("/tmp", Some("/:nas1/Media")) }];
        let work = Layout {
            name: "Work".into(),
            current: 1,
            tabs: vec![
                SessionTab {
                    pinned: true,
                    focus: 1,
                    views: vec![
                        PaneView { view: ViewMode::Grid, sort: SortKey::Size, ascending: false },
                        PaneView { view: ViewMode::List, sort: SortKey::Name, ascending: true },
                    ],
                    ..tab("/home/u/Work", Some("/:srv09/root/logs"))
                },
                tab("/home/u/Downloads", None),
            ],
        };
        c.put_layout(work.clone());
        c.put_layout(Layout { name: "Photos".into(), current: 0, tabs: vec![tab("/home/u/Pictures", None)] });
        c.layout_before = Some(Layout { name: "Work".into(), current: 0, tabs: vec![tab("/home/u", None)] });
        let text = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.layouts, c.layouts);
        assert_eq!(back.layout_before, c.layout_before);
        assert_eq!(back.session, c.session);
        assert_eq!(back.layouts[0], work);
        // the same name replaces, a rename keeps the names apart
        c.put_layout(Layout { name: "Work".into(), ..Default::default() });
        assert_eq!(c.layouts.len(), 2);
        assert!(c.layouts[0].tabs.is_empty());
        assert!(!c.rename_layout("Photos", "Work"));
        assert!(c.rename_layout("Photos", "Pictures"));
        assert_eq!(c.layouts[1].name, "Pictures");
        // a session written before the pins and the layouts still loads
        let old: Config = toml::from_str("[[session]]\nleft = \"/home/u\"\n").unwrap();
        assert_eq!(old.session, [tab("/home/u", None)]);
        assert!(old.layouts.is_empty() && old.layout_before.is_none());
    }

    #[test]
    fn the_lock_and_the_pairs_are_kept() {
        // a session written before the lock: off
        let old: Config = toml::from_str("[[session]]\nleft = \"/home/u\"\n").unwrap();
        assert!(!old.session[0].lock && old.folder_pairs.is_empty());
        let mut c = Config::default();
        c.session.push(SessionTab { left: "/home/u/dev".into(), right: Some("/:nas/backup".into()), lock: true, ..Default::default() });
        c.folder_pairs.push(FolderPair { left: "~/dev/app".into(), right: "/:nas/backup/app".into() });
        let back: Config = toml::from_str(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert!(back.session[0].lock);
        assert_eq!(back.folder_pairs, c.folder_pairs);
    }
}
