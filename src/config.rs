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
    pub view: ViewMode,
    pub grid_size: f32,
    pub sort: SortKey,
    pub ascending: bool,
    pub conflict: Conflict,
    pub sidebar: bool,
    pub sidebar_width: f32,
    pub info_panel: bool,
    pub thumbnails: bool,
    pub terminal: String,
    pub restore_session: bool,
    /// one ryfile stays in memory after its window closes: the next one opens at once
    pub stay_in_memory: bool,
    pub favorites: Vec<PathBuf>,
    pub notify: bool,
    /// opens the transfer window for a copy that is still running after a second
    pub open_transfer_window: bool,
    /// bytes per second for new transfers, 0 = no limit
    pub speed_limit: u64,
    pub session: Vec<SessionTab>,
    pub session_current: usize,
    /// folder icons chosen by hand (iconpick.rs): by path and by name
    pub folder_icons: crate::iconpick::FolderIcons,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionTab {
    pub left: PathBuf,
    pub right: Option<PathBuf>,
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
            view: ViewMode::List,
            grid_size: 96.0,
            sort: SortKey::Name,
            ascending: true,
            conflict: Conflict::Ask,
            sidebar: true,
            sidebar_width: 210.0,
            info_panel: false,
            thumbnails: true,
            terminal: String::new(),
            restore_session: true,
            stay_in_memory: true,
            favorites: Vec::new(),
            notify: true,
            open_transfer_window: true,
            speed_limit: 0,
            session: Vec::new(),
            session_current: 0,
            folder_icons: Default::default(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".config")).join("ryfile")
}

pub fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".cache"))
}

pub fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".local/share"))
}

impl Config {
    pub fn load() -> Config {
        let path = config_dir().join("config.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                // kept aside, so that the next save does not throw away favorites and tabs
                let bad = path.with_extension("toml.bad");
                eprintln!("ryfile: {}: {e}; using the defaults, the file is kept as {}", path.display(), bad.display());
                let _ = std::fs::rename(&path, &bad);
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) {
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

/// GTK bookmarks, shared with the other file managers: `file:///path Label`.
pub fn gtk_bookmarks() -> Vec<(PathBuf, String)> {
    let path = crate::fsx::home().join(".config/gtk-3.0/bookmarks");
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.lines()
        .filter_map(|l| {
            let (uri, label) = match l.split_once(' ') {
                Some((u, lbl)) => (u, Some(lbl.to_string())),
                None => (l, None),
            };
            let rest = uri.strip_prefix("file://")?;
            let p = crate::fsx::percent_decode_path(rest);
            let label = label.unwrap_or_else(|| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()));
            Some((p, label))
        })
        .collect()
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
