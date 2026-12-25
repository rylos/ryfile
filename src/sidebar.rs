//! The sidebar, laid out as rynas's (sidebar.js): sections titled in small capitals
//! (favorites, places, each drive with its free space and a usage bar under its title,
//! devices, network connections); a folder's arrow lists its subfolders in place, a tree
//! read on a thread; the item shown in the pane filled, with a thin accent bar on its left.

use crate::app::App;
use crate::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use crate::fsx;
use crate::i18n::{tr, trf};
use crate::pane::{DragPayload, Loc};
use crate::theme::Palette;
use crate::ui::*;
use crate::widgets;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The subfolders listed under a folder at most (rynas's TREE_MAX).
const TREE_MAX: usize = 400;
const G_FOLDER: &str = "\u{f024b}";

/// The folders opened in place in the sidebar and their subfolders, read on a thread and
/// read again every few seconds while shown.
#[derive(Default)]
pub struct SideTree {
    open: HashSet<PathBuf>,
    kids: HashMap<PathBuf, Vec<String>>,
    loading: HashSet<PathBuf>,
    read_at: HashMap<PathBuf, Instant>,
    rx: Option<std::sync::mpsc::Receiver<(PathBuf, Option<Vec<String>>)>>,
    tx: Option<std::sync::mpsc::Sender<(PathBuf, Option<Vec<String>>)>>,
}

impl SideTree {
    fn is_open(&self, p: &Path) -> bool {
        self.open.contains(p)
    }

    fn toggle(&mut self, p: &Path) {
        if !self.open.remove(p) {
            self.open.insert(p.to_path_buf());
            // opened by hand: read again now
            self.read_at.remove(p);
        }
    }

    /// The answers of the threads.
    fn receive(&mut self) {
        if let Some(rx) = &self.rx {
            while let Ok((p, kids)) = rx.try_recv() {
                self.loading.remove(&p);
                self.read_at.insert(p.clone(), Instant::now());
                match kids {
                    Some(k) => {
                        self.kids.insert(p, k);
                    }
                    // unreadable: nothing below
                    None => {
                        self.kids.insert(p, Vec::new());
                    }
                }
            }
        }
    }

    /// The subfolders of `p` (names, sorted), None while they are read the first time; a
    /// list older than a few seconds is read again in the background.
    fn kids(&mut self, p: &Path, ctx: &egui::Context) -> Option<&Vec<String>> {
        let stale = self.read_at.get(p).is_none_or(|t| t.elapsed() > Duration::from_secs(4));
        if stale && !self.loading.contains(p) {
            if self.tx.is_none() {
                let (tx, rx) = std::sync::mpsc::channel();
                self.tx = Some(tx);
                self.rx = Some(rx);
            }
            self.loading.insert(p.to_path_buf());
            let tx = self.tx.clone().expect("the channel");
            let path = p.to_path_buf();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let kids = subfolders(&path);
                if tx.send((path, kids)).is_ok() {
                    c.request_repaint();
                }
            });
        }
        self.kids.get(p)
    }

    /// Whether `p` is known to have no subfolders (its arrow hidden).
    fn leaf(&self, p: &Path, hidden: bool) -> bool {
        self.kids.get(p).is_some_and(|k| !k.iter().any(|n| hidden || !n.starts_with('.')))
    }
}

/// The names of the folders in `dir` (links to folders too), sorted; None when unreadable.
fn subfolders(dir: &Path) -> Option<Vec<String>> {
    let mut out: Vec<String> = if crate::vfs::is_remote(dir) {
        let l = fsx::list(dir);
        if l.error.is_some() {
            return None;
        }
        l.entries.iter().filter(|e| e.is_dir_like()).map(|e| e.name.clone()).collect()
    } else {
        std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir())))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    };
    out.sort_by(|a, b| fsx::natural_cmp(a, b));
    Some(out)
}

/// The lists of the sidebar whose items reorder by dragging.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Group {
    Fav,
    Place,
    Conn,
}

/// What is dragged inside the sidebar (rynas's application/x-rynas-files-fav, -conn, -vol),
/// apart from the list's [`DragPayload`]: an item of a list by its index, or a section by
/// its key.
#[derive(Clone, Debug)]
enum SideDrag {
    Item(Group, usize),
    Section(String),
}

const SEC_FAV: &str = "favorites";
const SEC_PLACES: &str = "places";
const SEC_DEVICES: &str = "devices";
const SEC_CONNS: &str = "connections";

#[derive(Clone)]
enum Click {
    Go(Loc),
    NewTab(Loc),
    OtherPane(PathBuf),
    Mount(String),
    Unmount(String, bool),
    RemoveFavorite(PathBuf),
    ToggleFavorite(PathBuf),
    RenameFavorite(PathBuf),
    RenameSection(String, String),
    ConnIcon(String, Rect),
    Describe(PathBuf, String),
    EmptyTrash,
    Drop(PathBuf, Vec<PathBuf>),
    NewConn,
    OpenConn(String, bool),
    EditConn(String),
    RenameConn(String),
    DeleteConn(String),
    Disconnect(String),
    /// a path (false) or an address (true) on the clipboard
    Copy(String, bool),
    Properties(PathBuf),
    /// the icon picker for a folder, beside its row
    Icon(PathBuf, Rect),
    /// a folder's subfolders shown or hidden
    Tree(PathBuf),
    /// an item of a list dragged from an index before (false) or after (true) another
    Reorder(Group, usize, usize, bool),
    /// folders of the list made favorites, at a place or at the end
    AddFavorites(Vec<PathBuf>, Option<usize>),
    /// a section dragged before (false) or after (true) the one at an index
    MoveSection(String, usize, bool),
    DefaultOrder,
    HideSection(String),
    ShowSections,
    HidePlace(String),
    ShowPlaces,
    DefaultPlaces,
}

/// A row of a sidebar menu: an icon, the text, what it does, red.
enum Row {
    Sep,
    Act(&'static str, String, Click, bool),
    /// shown but not available now (Empty the trash with nothing in it)
    Off(&'static str, String),
}

fn act(icon: &'static str, label: &str, c: Click) -> Row {
    Row::Act(icon, label.to_string(), c, false)
}

/// How an item of the sidebar is drawn.
struct Item<'a> {
    glyph: &'a str,
    label: &'a str,
    /// a second line under the name (`.si-sub`)
    sub: Option<String>,
    loc: Option<Loc>,
    /// the arrow that lists the subfolders: Some(open)
    arrow: Option<bool>,
    /// how far in the tree (0: an item of a section)
    depth: usize,
    extra: Option<Click>,
    /// the folder is not there (a favorite on a drive unplugged)
    gone: bool,
    /// its list, its place in it: it reorders by dragging
    slot: Option<(Group, usize)>,
    /// the rows of its menu
    menu: Vec<Row>,
    /// the folders dragged from the list, all folders: dropped at the top or bottom edge
    /// of a favorite they become favorites there
    drop_dirs: Option<&'a [PathBuf]>,
    /// where its icon chosen by hand is looked up when it has no folder (a connection's
    /// root)
    icon_key: Option<PathBuf>,
}

impl<'a> Item<'a> {
    fn new(glyph: &'a str, label: &'a str, loc: Option<Loc>) -> Self {
        Item { glyph, label, sub: None, loc, arrow: None, depth: 0, extra: None, gone: false, slot: None, menu: Vec::new(), drop_dirs: None, icon_key: None }
    }
}

/// A favorite: one of ryfile's, a GTK bookmark, or both.
pub struct Fav {
    pub path: PathBuf,
    pub label: String,
    pub ours: bool,
    pub bookmark: bool,
}

/// A section of the sidebar.
enum Sec {
    Favorites,
    Places,
    Drive(crate::devices::Device, &'static str, (u64, u64)),
    Devices,
    Connections,
}

/// A place: its key, icon, name, where it leads.
struct Place {
    key: String,
    glyph: &'static str,
    label: String,
    loc: Loc,
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

impl App {
    /// The favorites in the order shown: ryfile's and the GTK bookmarks every file manager
    /// shares, a folder in both shown once; the order dragged, the new ones at the end.
    pub fn fav_entries(&self) -> Vec<Fav> {
        let mut natural: Vec<Fav> = Vec::new();
        for p in &self.cfg.favorites {
            if natural.iter().any(|f| &f.path == p) {
                continue;
            }
            let label = self.cfg.favorite_labels.get(p).cloned().unwrap_or_else(|| name_of(p));
            natural.push(Fav { path: p.clone(), label, ours: true, bookmark: false });
        }
        for (p, l) in &self.bookmarks {
            match natural.iter_mut().find(|f| &f.path == p) {
                Some(f) => {
                    if f.ours && !f.bookmark && !self.cfg.favorite_labels.contains_key(p) {
                        f.label = l.clone();
                    }
                    f.bookmark = true;
                }
                None => natural.push(Fav { path: p.clone(), label: l.clone(), ours: false, bookmark: true }),
            }
        }
        let keys: Vec<PathBuf> = natural.iter().map(|f| f.path.clone()).collect();
        let order = crate::sideorder::saved_first(&self.cfg.favorites_order, &keys);
        let mut out = Vec::with_capacity(natural.len());
        for k in order {
            if let Some(i) = natural.iter().position(|f| f.path == k) {
                out.push(natural.swap_remove(i));
            }
        }
        out
    }

    /// A folder among ryfile's favorites or the GTK bookmarks.
    pub fn is_favorite(&self, p: &Path) -> bool {
        self.cfg.favorites.iter().any(|f| f == p) || self.bookmarks.iter().any(|(b, _)| b == p)
    }

    /// The bookmarks file rewritten by `f`, and read again.
    fn edit_gtk(&mut self, f: impl FnOnce(&str) -> String) {
        match crate::sideorder::edit_bookmarks(f) {
            Ok(true) => self.bookmarks = crate::config::gtk_bookmarks(),
            Ok(false) => {}
            Err(e) => self.toast(trf("Cannot write {}: {}", &[&crate::sideorder::bookmarks_file().display(), &e]), true),
        }
    }

    /// The favorites in a new order: ryfile's in the config, the GTK bookmarks in their file.
    fn set_favorite_order(&mut self, order: Vec<PathBuf>) {
        self.cfg.favorites.sort_by_key(|p| order.iter().position(|o| o == p).unwrap_or(usize::MAX));
        self.edit_gtk(|t| crate::sideorder::reorder_bookmarks(t, &order));
        self.cfg.favorites_order = order;
        self.cfg.save();
    }

    /// Folders made favorites at `at` (the end when None); those already there move there.
    fn add_favorites_at(&mut self, dirs: Vec<PathBuf>, at: Option<usize>) {
        let mut order: Vec<PathBuf> = self.fav_entries().into_iter().map(|f| f.path).collect();
        let mut at = at.unwrap_or(order.len()).min(order.len());
        let mut added = 0;
        for d in &dirs {
            if let Some(i) = order.iter().position(|p| p == d) {
                order.remove(i);
                if i < at {
                    at -= 1;
                }
            } else if !self.is_favorite(d) {
                self.cfg.favorites.push(d.clone());
                added += 1;
            }
        }
        for (k, d) in dirs.into_iter().enumerate() {
            order.insert(at + k, d);
        }
        self.set_favorite_order(order);
        if added > 0 {
            self.toast(tr("Added to favorites"), false);
        }
    }

    /// A favorite taken out: from ryfile's and from the GTK bookmarks.
    pub fn remove_favorite(&mut self, p: &Path) {
        self.cfg.favorites.retain(|f| f != p);
        self.cfg.favorite_labels.remove(p);
        self.cfg.favorites_order.retain(|f| f != p);
        if self.bookmarks.iter().any(|(b, _)| b == p) {
            self.edit_gtk(|t| crate::sideorder::remove_bookmark(t, p));
        }
        self.cfg.save();
        self.toast(tr("Removed from favorites"), false);
    }

    /// A favorite's name in the sidebar (the folder keeps its own); empty: the folder's name.
    /// Names a section's title; empty or the usual name puts the usual one back.
    pub fn rename_section(&mut self, key: &str, label: &str, default: &str) {
        let label = label.trim();
        if label.is_empty() || label == default {
            self.cfg.section_labels.remove(key);
        } else {
            self.cfg.section_labels.insert(key.to_string(), label.to_string());
        }
        self.cfg.save();
    }

    /// Sets the description shown under a sidebar item; empty takes it away.
    pub fn describe(&mut self, key: &Path, text: &str) {
        let (k, text) = (key.to_string_lossy().into_owned(), text.trim());
        if text.is_empty() {
            self.cfg.descriptions.remove(&k);
        } else {
            self.cfg.descriptions.insert(k, text.to_string());
        }
        set_descriptions(&self.cfg.descriptions);
        self.cfg.save();
    }

    pub fn rename_favorite(&mut self, p: &Path, label: &str) {
        let label = label.trim();
        if self.cfg.favorites.iter().any(|f| f == p) {
            if label.is_empty() || label == name_of(p) {
                self.cfg.favorite_labels.remove(p);
            } else {
                self.cfg.favorite_labels.insert(p.to_path_buf(), label.to_string());
            }
            self.cfg.save();
        }
        if self.bookmarks.iter().any(|(b, _)| b == p) {
            self.edit_gtk(|t| crate::sideorder::relabel_bookmark(t, p, label));
        }
    }

    /// The panes inside a connection go home.
    fn leave_conn(&mut self, id: &str) {
        let ctx = self.ctx.clone();
        let root = crate::conns::join(id, &[]);
        for t in &mut self.tabs {
            for p in &mut t.panes {
                if p.dir().is_some_and(|d| d.starts_with(&root)) {
                    p.go(Loc::Dir(fsx::home()), &ctx);
                }
            }
        }
    }

    /// Whether a transfer that is not over, waiting or paused included, reads or writes the
    /// drive `dev`.
    fn drive_in_use(&self, dev: &str) -> bool {
        let Some(at) = self.devices.iter().find(|d| d.dev.as_deref() == Some(dev)).and_then(|d| d.mount.clone()) else { return false };
        self.jobs
            .jobs
            .iter()
            .any(|j| !j.prog.lock().unwrap().status.finished() && std::iter::once(&j.spec.dest).chain(&j.spec.sources).any(|p| p.starts_with(&at)))
    }

    pub fn rename_conn(&mut self, id: &str, name: &str) {
        let put = |all: &mut Vec<crate::conns::Conn>| {
            if let Some(c) = all.iter_mut().find(|c| c.id == id) {
                c.name = name.trim().to_string();
            }
        };
        if let Err(e) = crate::vfs::change_connections(put) {
            self.toast(e.to_string(), true);
        }
    }

    pub fn delete_conn(&mut self, id: &str) {
        self.leave_conn(id);
        crate::vfs::disconnect(id);
        if let Err(e) = crate::vfs::change_connections(|all| all.retain(|c| c.id != id)) {
            self.toast(e.to_string(), true);
        }
        // its icon chosen by hand goes with it
        let root = crate::conns::join(id, &[]).to_string_lossy().into_owned();
        if self.cfg.folder_icons.paths.remove(&root).is_some() {
            crate::iconpick::set(&self.cfg.folder_icons);
            self.cfg.save();
        }
    }

    /// The folders among those dragged from the list (read once for each drag).
    fn dragged_dirs(&self, ctx: &egui::Context) -> Option<(Vec<PathBuf>, bool)> {
        let payload = egui::DragAndDrop::payload::<DragPayload>(ctx)?;
        let key = std::sync::Arc::as_ptr(&payload) as usize;
        let id = egui::Id::unique("side-drag-dirs");
        if let Some((k, dirs, all)) = ctx.data(|d| d.get_temp::<(usize, Vec<PathBuf>, bool)>(id))
            && k == key
        {
            return Some((dirs, all));
        }
        let is_dir = |x: &PathBuf| {
            self.tab()
                .panes
                .iter()
                .flat_map(|p| p.entries.iter())
                .find(|e| &e.path == x)
                .map(|e| e.is_dir_like())
                .unwrap_or_else(|| !crate::vfs::is_remote(x) && x.is_dir())
        };
        let dirs: Vec<PathBuf> = payload.paths.iter().filter(|x| is_dir(x)).cloned().collect();
        let all = !dirs.is_empty() && dirs.len() == payload.paths.len();
        ctx.data_mut(|d| d.insert_temp(id, (key, dirs.clone(), all)));
        Some((dirs, all))
    }

    /// The places in their order, without the hidden ones.
    fn places(&self) -> Vec<Place> {
        let home = fsx::home();
        let mut all = vec![Place { key: "home".into(), glyph: G_HOME, label: tr("Home").into(), loc: Loc::Dir(home) }];
        for (name, p) in &self.user_dirs {
            all.push(Place { key: p.to_string_lossy().into_owned(), glyph: crate::icons::folder_glyph(name), label: name.clone(), loc: Loc::Dir(p.clone()) });
        }
        all.push(Place { key: "trash".into(), glyph: if self.trash_empty { G_TRASH_EMPTY } else { G_TRASH_FULL }, label: tr("Trash").into(), loc: Loc::Trash });
        all.push(Place { key: "root".into(), glyph: G_ROOT, label: tr("Root").into(), loc: Loc::Dir(PathBuf::from("/")) });
        let keys: Vec<String> = all.iter().map(|p| p.key.clone()).collect();
        let order = crate::sideorder::saved_order(&self.cfg.places_order, &keys);
        let mut out = Vec::new();
        // a file chooser that picks or names files starts with the files used lately
        if self.chooser_recent() {
            out.push(Place { key: "recent".into(), glyph: G_RECENT, label: tr("Recent").into(), loc: Loc::Recent });
        }
        for k in order {
            if self.cfg.hidden_places.contains(&k) {
                continue;
            }
            if let Some(i) = all.iter().position(|p| p.key == k) {
                out.push(all.swap_remove(i));
            }
        }
        out
    }

    /// The menu rows of a folder: open it in a new tab or the other pane, its path, its
    /// icon, its properties.
    fn folder_rows(&self, p: &Path, split: bool, favorite: bool) -> Vec<Row> {
        let mut rows = vec![act("@plus", tr("Open in new tab"), Click::NewTab(Loc::Dir(p.to_path_buf())))];
        if split {
            rows.push(act("@split", tr("Open in the other pane"), Click::OtherPane(p.to_path_buf())));
        }
        rows.push(Row::Sep);
        if favorite {
            rows.push(act("@star", tr(if self.is_favorite(p) { "Remove from favorites" } else { "Add to favorites" }), Click::ToggleFavorite(p.to_path_buf())));
        }
        rows.push(act("@palette", tr("Icon…"), Click::Icon(p.to_path_buf(), Rect::NOTHING)));
        rows.push(act("@rename", tr("Description…"), Click::Describe(p.to_path_buf(), name_of(p))));
        rows.push(act("@link", tr("Copy path"), Click::Copy(crate::vfs::display(p), false)));
        rows.push(act("@info", tr("Properties"), Click::Properties(p.to_path_buf())));
        rows
    }

    /// The sections in their order: their keys, without the hidden ones.
    fn sections(&self, others: bool) -> Vec<(String, Sec)> {
        let mut all: Vec<(String, Sec)> = Vec::new();
        if self.cfg.show_favorites {
            all.push((SEC_FAV.into(), Sec::Favorites));
        }
        all.push((SEC_PLACES.into(), Sec::Places));
        for d in &self.devices {
            let g = if d.network {
                G_NET
            } else if d.removable {
                G_USB
            } else {
                G_DRIVE
            };
            if let Some(m) = &d.mount
                && let Some(u) = self.usage.get(m).copied()
            {
                all.push((format!("drive:{}", m.display()), Sec::Drive(d.clone(), g, u)));
            }
        }
        if others {
            all.push((SEC_DEVICES.into(), Sec::Devices));
        }
        all.push((SEC_CONNS.into(), Sec::Connections));
        let keys: Vec<String> = all.iter().map(|(k, _)| k.clone()).collect();
        let order = crate::sideorder::saved_order(&self.cfg.sidebar_order, &keys);
        let mut out = Vec::new();
        for k in order {
            if self.cfg.hidden_sections.contains(&k) {
                continue;
            }
            if let Some(i) = all.iter().position(|(x, _)| *x == k) {
                out.push(all.swap_remove(i));
            }
        }
        out
    }

    pub fn draw_sidebar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let mut clicks: Vec<Click> = Vec::new();
        let current = self.pane().loc.clone();
        let ctx = self.ctx.clone();
        self.side_tree.receive();
        let split = self.tab().panes.len() == 2;
        let dragged = self.dragged_dirs(&ctx);
        let title_dirs: Option<Vec<PathBuf>> = dragged.as_ref().map(|(d, _)| d.clone()).filter(|d| !d.is_empty());
        let item_dirs: Option<Vec<PathBuf>> = dragged.as_ref().filter(|(_, all)| *all).map(|(d, _)| d.clone());
        // the drives not mounted and the network mounts, phones and cameras on USB (MTP)
        let devices = self.devices.clone();
        let others: Vec<(crate::devices::Device, &'static str)> = devices
            .into_iter()
            .filter(|d| d.mount.as_ref().is_none_or(|m| !self.usage.contains_key(m)) && !d.of_connection)
            .map(|d| {
                let g = if d.network {
                    G_NET
                } else if d.removable {
                    G_USB
                } else {
                    G_DRIVE
                };
                (d, g)
            })
            .collect();
        let phones = crate::vfs::mtp_devices();
        let sections = self.sections(!others.is_empty() || !phones.is_empty());
        let sec_keys: Vec<String> = sections.iter().map(|(k, _)| k.clone()).collect();
        let places = self.places();
        let place_keys: Vec<String> = places.iter().map(|p| p.key.clone()).collect();
        let favs = if self.cfg.show_favorites { self.fav_entries() } else { Vec::new() };
        let resp = egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(self.cfg.sidebar_width)
            .size_range(170.0..=420.0)
            .frame(egui::Frame::NONE.fill(pal.surface).inner_margin(egui::Margin { left: 8, right: 8, top: 0, bottom: 0 }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add_space(10.0);
                    let hidden = self.cfg.show_hidden;
                    let n = sections.len();
                    for (idx, (key, sec)) in sections.iter().enumerate() {
                        match sec {
                            // favorites: ryfile's and the GTK bookmarks every file manager shares
                            Sec::Favorites => {
                                self.section_title(ui, &pal, key, tr("Favorites"), None, (idx, n), Vec::new(), title_dirs.as_deref(), &mut clicks);
                                if favs.is_empty() {
                                    hint(ui, &pal, tr("Ctrl+D adds the open folder"));
                                }
                                let count = favs.len();
                                for (i, f) in favs.iter().enumerate() {
                                    let p = &f.path;
                                    let g = crate::icons::folder_glyph(&name_of(p));
                                    let exists = self.fav_ok.get(p).copied().unwrap_or(true);
                                    let mut it = Item::new(if exists { g } else { G_STAR }, &f.label, exists.then(|| Loc::Dir(p.clone())));
                                    it.extra = Some(Click::RemoveFavorite(p.clone()));
                                    it.gone = !exists;
                                    it.slot = Some((Group::Fav, i));
                                    it.drop_dirs = item_dirs.as_deref();
                                    if !exists {
                                        it.sub = Some(tr("not available").into());
                                    }
                                    let mut rows = Vec::new();
                                    if exists {
                                        rows.push(act("@plus", tr("Open in new tab"), Click::NewTab(Loc::Dir(p.clone()))));
                                        if split {
                                            rows.push(act("@split", tr("Open in the other pane"), Click::OtherPane(p.clone())));
                                        }
                                        rows.push(Row::Sep);
                                    }
                                    rows.push(act("@rename", tr("Rename…"), Click::RenameFavorite(p.clone())));
                                    rows.push(act("@rename", tr("Description…"), Click::Describe(p.clone(), f.label.clone())));
                                    if exists {
                                        rows.push(act("@palette", tr("Icon…"), Click::Icon(p.clone(), Rect::NOTHING)));
                                    }
                                    move_rows(&mut rows, Group::Fav, i, count);
                                    rows.push(Row::Sep);
                                    rows.push(act("@link", tr("Copy path"), Click::Copy(crate::vfs::display(p), false)));
                                    if exists {
                                        rows.push(act("@info", tr("Properties"), Click::Properties(p.clone())));
                                    }
                                    rows.push(Row::Sep);
                                    rows.push(Row::Act("@star", tr("Remove from favorites").into(), Click::RemoveFavorite(p.clone()), true));
                                    it.menu = rows;
                                    self.tree_item(ui, it, p, &current, &pal, &mut clicks, hidden, &ctx, split);
                                }
                            }
                            // places, with the space left on the home folder's drive
                            Sec::Places => {
                                let mut extra = Vec::new();
                                if !self.cfg.hidden_places.is_empty() {
                                    extra.push(act("@eye", &trf("Show hidden places ({})", &[&self.cfg.hidden_places.len()]), Click::ShowPlaces));
                                }
                                if !self.cfg.places_order.is_empty() {
                                    extra.push(act("@refresh", tr("Places in the default order"), Click::DefaultPlaces));
                                }
                                let usage = self.usage.get(&fsx::home()).copied();
                                self.section_title(ui, &pal, key, tr("Places"), usage, (idx, n), extra, None, &mut clicks);
                                let count = places.len();
                                for (i, pl) in places.iter().enumerate() {
                                    let mut it = Item::new(pl.glyph, &pl.label, Some(pl.loc.clone()));
                                    it.slot = Some((Group::Place, i));
                                    let mut rows = match &pl.loc {
                                        Loc::Dir(p) => self.folder_rows(p, split, true),
                                        Loc::Trash => {
                                            let mut r = vec![act("@plus", tr("Open in new tab"), Click::NewTab(Loc::Trash)), Row::Sep];
                                            // nothing to empty: the row is there, disabled
                                            r.push(if self.trash_empty {
                                                Row::Off("@trash", tr("Empty the trash").into())
                                            } else {
                                                Row::Act("@trash", tr("Empty the trash").into(), Click::EmptyTrash, true)
                                            });
                                            r.push(Row::Sep);
                                            r
                                        }
                                        Loc::Recent => Vec::new(),
                                    };
                                    if pl.loc != Loc::Recent {
                                        move_rows(&mut rows, Group::Place, i, count);
                                        rows.push(Row::Sep);
                                        rows.push(act("@eye", tr("Hide"), Click::HidePlace(pl.key.clone())));
                                    } else {
                                        it.slot = None;
                                    }
                                    it.menu = rows;
                                    match &pl.loc {
                                        Loc::Dir(p) => {
                                            let p = p.clone();
                                            self.tree_item(ui, it, &p, &current, &pal, &mut clicks, hidden, &ctx, split);
                                        }
                                        Loc::Trash => {
                                            if !self.trash_empty {
                                                it.extra = Some(Click::EmptyTrash);
                                            }
                                            // the arrow's room kept: its icon and name line up with the folders'
                                            it.arrow = Some(false);
                                            item_ex(ui, it, &current, &pal, &mut clicks, false, true);
                                        }
                                        Loc::Recent => {
                                            it.arrow = Some(false);
                                            item_ex(ui, it, &current, &pal, &mut clicks, false, true);
                                        }
                                    }
                                }
                            }
                            // a drive under a title of its own, with its free space and a usage bar
                            Sec::Drive(d, g, u) => {
                                let m = d.mount.clone().unwrap_or_default();
                                let mut extra = vec![
                                    act("@plus", tr("Open in new tab"), Click::NewTab(Loc::Dir(m.clone()))),
                                    act("@link", tr("Copy path"), Click::Copy(m.display().to_string(), false)),
                                ];
                                let eject = if d.removable { d.dev.clone() } else { None };
                                if let Some(dev) = &eject {
                                    extra.push(act("@eject", tr("Eject"), Click::Unmount(dev.clone(), true)));
                                }
                                self.section_title(ui, &pal, key, &d.label, Some(*u), (idx, n), extra, None, &mut clicks);
                                let mut it = Item::new(g, &d.label, Some(Loc::Dir(m.clone())));
                                it.extra = eject.clone().map(|x| Click::Unmount(x, true));
                                let mut rows = self.folder_rows(&m, split, true);
                                if let Some(dev) = &eject {
                                    rows.push(Row::Sep);
                                    rows.push(act("@eject", tr("Unmount"), Click::Unmount(dev.clone(), false)));
                                    rows.push(act("@eject", tr("Eject"), Click::Unmount(dev.clone(), true)));
                                }
                                it.menu = rows;
                                self.tree_item(ui, it, &m, &current, &pal, &mut clicks, hidden, &ctx, split);
                            }
                            Sec::Devices => {
                                self.section_title(ui, &pal, key, tr("Devices"), None, (idx, n), Vec::new(), None, &mut clicks);
                                for (d, g) in &others {
                                    match (&d.mount, &d.dev) {
                                        (Some(m), _) => {
                                            let m = m.clone();
                                            let mut it = Item::new(g, &d.label, Some(Loc::Dir(m.clone())));
                                            it.menu = self.folder_rows(&m, split, true);
                                            self.tree_item(ui, it, &m, &current, &pal, &mut clicks, hidden, &ctx, split);
                                        }
                                        (None, Some(dev)) => {
                                            let mut it = Item::new(g, &d.label, None);
                                            it.sub = Some(tr("not mounted").into());
                                            it.gone = true;
                                            it.menu = vec![act("@drive", tr("Mount"), Click::Mount(dev.clone()))];
                                            let r = item(ui, it, &current, &pal, &mut clicks);
                                            if r.clicked() {
                                                clicks.push(Click::Mount(dev.clone()));
                                            }
                                            r.on_hover_text(trf("{} · {} · not mounted: click to mount", &[dev, &d.fstype]));
                                        }
                                        _ => {}
                                    }
                                }
                                for c in &phones {
                                    let connected = crate::vfs::is_connected(&c.id);
                                    let mut it = Item::new(G_PHONE, &c.name, None);
                                    it.sub = Some("USB".into());
                                    it.extra = connected.then(|| Click::Disconnect(c.id.clone()));
                                    it.menu = vec![
                                        act("@forward", tr("Open"), Click::OpenConn(c.id.clone(), false)),
                                        act("@plus", tr("Open in new tab"), Click::OpenConn(c.id.clone(), true)),
                                    ];
                                    if connected {
                                        it.menu.push(Row::Sep);
                                        it.menu.push(act("@eject", tr("Disconnect"), Click::Disconnect(c.id.clone())));
                                    }
                                    let r = item(ui, it, &current, &pal, &mut clicks);
                                    if r.clicked() {
                                        clicks.push(Click::OpenConn(c.id.clone(), false));
                                    }
                                    if r.middle_clicked() {
                                        clicks.push(Click::OpenConn(c.id.clone(), true));
                                    }
                                    r.on_hover_text(if connected {
                                        tr("Phone or camera on USB (MTP)")
                                    } else {
                                        tr("Phone or camera on USB (MTP): click to open; unlock it and allow file transfer")
                                    });
                                }
                            }
                            // the remote servers (SMB, SFTP), the + of the title adds one
                            Sec::Connections => {
                                let extra = vec![act("@plus", tr("New connection"), Click::NewConn)];
                                let t = self.section_title(ui, &pal, key, tr("Connections"), None, (idx, n), extra, None, &mut clicks);
                                let add = Rect::from_center_size(Pos2::new(t.right() - 14.0, t.top() + 17.5), Vec2::splat(18.0));
                                let ar = ui.interact(add, ui.scope_id().with("side-add"), Sense::click()).on_hover_text(tr("New connection"));
                                if ar.hovered() {
                                    ui.painter().rect_filled(add, CornerRadius::same(4), pal.surface2);
                                }
                                widgets::glyph(ui.painter(), add.center(), 14.0, G_PLUS, if ar.hovered() { pal.accent } else { pal.subtle });
                                if ar.clicked() {
                                    clicks.push(Click::NewConn);
                                }
                                let conns = crate::vfs::connections();
                                if conns.is_empty() {
                                    hint(ui, &pal, tr("SMB or SFTP servers: \\\\server in the path bar, or the +"));
                                }
                                let in_conn = match &current {
                                    Loc::Dir(d) => crate::vfs::split(d).map(|(id, _)| id),
                                    Loc::Trash | Loc::Recent => None,
                                };
                                let count = conns.len();
                                for (i, c) in conns.iter().enumerate() {
                                    let connected = crate::vfs::is_connected(&c.id);
                                    let mut it = Item::new(G_NET, &c.name, None);
                                    it.sub = Some(if c.kind == crate::conns::Kind::Sftp { format!("SFTP · {}", c.host) } else { c.host.clone() });
                                    it.extra = connected.then(|| Click::Disconnect(c.id.clone()));
                                    it.slot = Some((Group::Conn, i));
                                    it.icon_key = Some(crate::conns::join(&c.id, &[]));
                                    let mut rows = vec![
                                        act("@forward", tr("Open"), Click::OpenConn(c.id.clone(), false)),
                                        act("@plus", tr("Open in new tab"), Click::OpenConn(c.id.clone(), true)),
                                        Row::Sep,
                                        act("@rename", tr("Rename…"), Click::RenameConn(c.id.clone())),
                                        act("@settings", tr("Edit…"), Click::EditConn(c.id.clone())),
                                        act("@palette", tr("Icon…"), Click::ConnIcon(c.id.clone(), Rect::NOTHING)),
                                        act("@rename", tr("Description…"), Click::Describe(crate::conns::join(&c.id, &[]), c.name.clone())),
                                    ];
                                    move_rows(&mut rows, Group::Conn, i, count);
                                    rows.push(Row::Sep);
                                    rows.push(act("@link", tr("Copy address"), Click::Copy(c.uri(), true)));
                                    if connected {
                                        rows.push(act("@eject", tr("Disconnect"), Click::Disconnect(c.id.clone())));
                                    }
                                    rows.push(Row::Sep);
                                    rows.push(Row::Act("@trash", tr("Delete connection").into(), Click::DeleteConn(c.id.clone()), true));
                                    it.menu = rows;
                                    // a click opens it where it starts (connecting on a thread): no loc here
                                    let root = crate::conns::join(&c.id, &[]);
                                    let r = self.tree_item_lit(
                                        ui,
                                        it,
                                        &root,
                                        &current,
                                        &pal,
                                        &mut clicks,
                                        hidden,
                                        &ctx,
                                        split,
                                        in_conn.as_deref() == Some(c.id.as_str()),
                                    );
                                    if r.clicked() {
                                        clicks.push(Click::OpenConn(c.id.clone(), false));
                                    }
                                    if r.middle_clicked() {
                                        clicks.push(Click::OpenConn(c.id.clone(), true));
                                    }
                                    r.on_hover_text(c.uri());
                                }
                            }
                        }
                    }
                    ui.add_space(16.0);
                });
            });
        // the sidebar's edge, as rynas's border-right
        let r = resp.response.rect;
        ui.painter().vline(r.right(), r.y_range(), Stroke::new(1.0, pal.border));
        self.cfg.sidebar_width = resp.response.rect.width();
        for c in clicks {
            match c {
                Click::Go(l) => self.navigate(l),
                Click::NewTab(l) => self.add_tab(l, None),
                Click::OtherPane(p) => self.open_in_other_pane(p),
                Click::Tree(p) => self.side_tree.toggle(&p),
                Click::Mount(dev) => {
                    self.toast(trf("Mounting {}…", &[&dev]), false);
                    self.in_background(move || match crate::devices::mount(&dev) {
                        Ok(p) => vec![crate::app::BgDone::Reload, crate::app::BgDone::Navigate(p)],
                        Err(e) => vec![crate::app::BgDone::Toast(trf("Cannot mount {}: {}", &[&dev, &e]), true)],
                    });
                }
                Click::Unmount(dev, _) if self.drive_in_use(&dev) => {
                    self.toast(tr("A transfer uses this drive: wait for it or cancel it").to_string(), true);
                }
                Click::Unmount(dev, power) => {
                    // leave the drive first, or it stays busy
                    if let Some(m) = self.devices.iter().find(|d| d.dev.as_deref() == Some(&dev)).and_then(|d| d.mount.clone()) {
                        for t in &mut self.tabs {
                            for p in &mut t.panes {
                                if p.dir().is_some_and(|d| d.starts_with(&m)) {
                                    p.go(Loc::Dir(fsx::home()), &ctx);
                                }
                            }
                        }
                    }
                    self.in_background(move || match crate::devices::unmount(&dev, power) {
                        Ok(()) => vec![crate::app::BgDone::Toast(tr("The drive can be removed safely").into(), false), crate::app::BgDone::Reload],
                        Err(e) => vec![crate::app::BgDone::Toast(e, true)],
                    });
                }
                Click::RemoveFavorite(p) => self.remove_favorite(&p),
                Click::ToggleFavorite(p) => self.toggle_favorite(p),
                Click::RenameFavorite(p) => {
                    let name = self.fav_entries().into_iter().find(|f| f.path == p).map(|f| f.label).unwrap_or_else(|| name_of(&p));
                    self.dialog = crate::app::Dialog::RenameFavorite { path: p, name, fresh: true };
                }
                Click::RenameSection(key, default) => {
                    let name = self.cfg.section_labels.get(&key).cloned().unwrap_or_else(|| default.clone());
                    self.dialog = crate::app::Dialog::RenameSection { key, name, default, fresh: true };
                }
                Click::OpenConn(id, new_tab) => {
                    let name = crate::vfs::connection(&id).map(|c| c.name).unwrap_or_default();
                    if !crate::vfs::is_connected(&id) {
                        self.toast(trf("Connecting to {}…", &[&name]), false);
                    }
                    self.in_background(move || match crate::vfs::start_of(&id) {
                        Ok(p) if new_tab => vec![crate::app::BgDone::NewTab(p)],
                        Ok(p) => vec![crate::app::BgDone::Navigate(p)],
                        Err(e) => vec![crate::app::BgDone::Toast(format!("{name}: {}", crate::vfs::describe(&e)), true)],
                    });
                }
                Click::NewConn => self.dialog = crate::app::Dialog::Connect(Box::new(crate::dialogs::ConnForm::new(None))),
                Click::EditConn(id) => {
                    if let Some(c) = crate::vfs::connection(&id) {
                        self.dialog = crate::app::Dialog::Connect(Box::new(crate::dialogs::ConnForm::new(Some(c))));
                    }
                }
                Click::RenameConn(id) => {
                    if let Some(c) = crate::vfs::connection(&id) {
                        self.dialog = crate::app::Dialog::RenameConn { id, name: c.name, fresh: true };
                    }
                }
                Click::DeleteConn(id) => {
                    if let Some(c) = crate::vfs::connection(&id) {
                        self.dialog = crate::app::Dialog::DeleteConn { id, name: c.name };
                    }
                }
                Click::Disconnect(id) => {
                    self.leave_conn(&id);
                    crate::vfs::disconnect(&id);
                }
                Click::Copy(text, address) => {
                    crate::clip::copy_text(&self.ctx, text);
                    let what = if address { crate::app::plural(1, "address", "addresses") } else { crate::app::plural(1, "path", "paths") };
                    self.toast(trf("Copied {} as text", &[&what]), false);
                }
                Click::Properties(p) => {
                    match p.parent() {
                        Some(parent) => {
                            self.navigate(Loc::Dir(parent.to_path_buf()));
                            self.pane_mut().select_after = Some(vec![p]);
                        }
                        None => self.navigate(Loc::Dir(p)),
                    }
                    self.cfg.info_panel = true;
                }
                Click::EmptyTrash => self.dialog = crate::app::Dialog::ConfirmEmptyTrash,
                Click::Icon(p, anchor) => self.pick_icon(p, anchor),
                Click::ConnIcon(id, anchor) => self.pick_conn_icon(&id, anchor),
                Click::Describe(key, name) => {
                    let text = self.cfg.descriptions.get(&key.to_string_lossy().into_owned()).cloned().unwrap_or_default();
                    self.dialog = crate::app::Dialog::Describe { key, name, text, fresh: true };
                }
                Click::Drop(target, paths) => {
                    let mods = ctx.input(|i| i.modifiers);
                    if target.as_os_str() == "trash:" {
                        self.start_job(crate::jobs::Spec {
                            op: crate::jobs::Op::Trash,
                            sources: paths,
                            dest: PathBuf::new(),
                            verify: false,
                            policy: crate::config::Conflict::Ask,
                        });
                    } else {
                        self.drop_items(target, paths, mods);
                    }
                }
                Click::Reorder(g, from, at, after) => {
                    let to = crate::sideorder::drop_index(from, at, after);
                    match g {
                        Group::Fav => {
                            let mut order: Vec<PathBuf> = self.fav_entries().into_iter().map(|f| f.path).collect();
                            if crate::sideorder::move_in(&mut order, from, to) {
                                self.set_favorite_order(order);
                            }
                        }
                        Group::Place => {
                            let mut order = place_keys.clone();
                            if crate::sideorder::move_in(&mut order, from, to) {
                                self.cfg.places_order = order;
                                self.cfg.save();
                            }
                        }
                        Group::Conn => {
                            // the places are those of the list shown
                            let mut shown: Vec<String> = crate::vfs::connections().into_iter().map(|c| c.id).collect();
                            if crate::sideorder::move_in(&mut shown, from, to)
                                && let Err(e) =
                                    crate::vfs::change_connections(|all| all.sort_by_key(|c| shown.iter().position(|id| *id == c.id).unwrap_or(usize::MAX)))
                            {
                                self.toast(e.to_string(), true);
                            }
                        }
                    }
                }
                Click::AddFavorites(dirs, at) => self.add_favorites_at(dirs, at),
                Click::MoveSection(key, at, after) => {
                    let mut order = sec_keys.clone();
                    if let Some(from) = order.iter().position(|k| *k == key)
                        && crate::sideorder::move_in(&mut order, from, crate::sideorder::drop_index(from, at, after))
                    {
                        self.cfg.sidebar_order = order;
                        self.cfg.save();
                    }
                }
                Click::DefaultOrder => {
                    self.cfg.sidebar_order.clear();
                    self.cfg.save();
                }
                Click::HideSection(key) => {
                    if key == SEC_FAV {
                        self.cfg.show_favorites = false;
                    } else if !self.cfg.hidden_sections.contains(&key) {
                        self.cfg.hidden_sections.push(key);
                    }
                    self.cfg.save();
                }
                Click::ShowSections => {
                    self.cfg.hidden_sections.clear();
                    self.cfg.show_favorites = true;
                    self.cfg.save();
                }
                Click::HidePlace(key) => {
                    if !self.cfg.hidden_places.contains(&key) {
                        self.cfg.hidden_places.push(key);
                    }
                    self.cfg.save();
                }
                Click::ShowPlaces => {
                    self.cfg.hidden_places.clear();
                    self.cfg.save();
                }
                Click::DefaultPlaces => {
                    self.cfg.places_order.clear();
                    self.cfg.save();
                }
            }
        }
    }

    /// A section title (`.side-title`), `usage` for a drive: its free space on the right, a
    /// usage bar under it (amber past 85 %, red past 95 %). It reorders by dragging (rynas's
    /// `.vol-title`), a line showing where it lands; its menu moves it, hides it, puts the
    /// sections back in their order. The Favorites title takes folders dragged from the
    /// list (`.side-title.drop`).
    #[allow(clippy::too_many_arguments)]
    fn section_title(
        &self,
        ui: &mut egui::Ui,
        pal: &Palette,
        key: &str,
        title: &str,
        usage: Option<(u64, u64)>,
        (idx, n): (usize, usize),
        extra: Vec<Row>,
        drop_dirs: Option<&[PathBuf]>,
        clicks: &mut Vec<Click>,
    ) -> Rect {
        let default = title;
        let title = self.cfg.section_labels.get(key).map(String::as_str).unwrap_or(title);
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 31.0), Sense::hover());
        let resp = ui.interact(rect, egui::Id::unique(("side-title", key)), Sense::click_and_drag());
        resp.dnd_set_drag_payload(SideDrag::Section(key.to_string()));
        if resp.dragged() {
            ghost(ui.ctx(), pal, title);
        }
        let fav_drop = drop_dirs.filter(|_| key == SEC_FAV && resp.dnd_hover_payload::<DragPayload>().is_some());
        let mut tp = *pal;
        if fav_drop.is_some() {
            tp.subtle = pal.accent;
        }
        let usage = usage.filter(|(_, t)| *t > 0);
        let free = usage.map(|(f, _)| fsx::human(f));
        widgets::side_title_at(ui, &tp, rect, title, free.as_deref());
        if let Some(dirs) = fav_drop {
            let r = rect.shrink2(Vec2::new(1.0, 3.0));
            let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            ui.painter().extend(egui::Shape::dashed_line(&pts, Stroke::new(2.0, pal.accent), 5.0, 3.0));
            if resp.dnd_release_payload::<DragPayload>().is_some() {
                clicks.push(Click::AddFavorites(dirs.to_vec(), None));
            }
        }
        if let Some(d) = resp.dnd_hover_payload::<SideDrag>()
            && let SideDrag::Section(from) = &*d
        {
            let after = ui.ctx().pointer_latest_pos().is_some_and(|p| p.y > rect.center().y);
            insertion_line(ui, pal, rect, after);
            let from = from.clone();
            if resp.dnd_release_payload::<SideDrag>().is_some() {
                clicks.push(Click::MoveSection(from, idx, after));
            }
        }
        let resp = match usage {
            Some((free, total)) if !resp.dragged() => resp.on_hover_text(trf("{} free of {}", &[&fsx::human(free), &fsx::human(total)])),
            _ => resp,
        };
        let mut rows = Vec::new();
        if idx > 0 {
            rows.push(act("@up", tr("Move up"), Click::MoveSection(key.to_string(), idx - 1, false)));
        }
        if idx + 1 < n {
            rows.push(act("@down", tr("Move down"), Click::MoveSection(key.to_string(), idx + 1, true)));
        }
        if !extra.is_empty() {
            rows.push(Row::Sep);
            rows.extend(extra);
        }
        rows.push(Row::Sep);
        rows.push(act("@rename", tr("Rename…"), Click::RenameSection(key.to_string(), default.to_string())));
        rows.push(act("@eye", tr("Hide section"), Click::HideSection(key.to_string())));
        let hidden = self.cfg.hidden_sections.len() + usize::from(!self.cfg.show_favorites);
        if hidden > 0 {
            rows.push(act("@eye", &trf("Show hidden sections ({})", &[&hidden]), Click::ShowSections));
        }
        if !self.cfg.sidebar_order.is_empty() {
            rows.push(act("@refresh", tr("Default order"), Click::DefaultOrder));
        }
        menu(&resp, pal, &rows, rect, clicks);
        if let Some(u) = usage {
            let (free, total) = u;
            let used = 1.0 - free as f32 / total as f32;
            let w = ui.available_width();
            let (bar, _) = ui.allocate_exact_size(Vec2::new(w, 9.0), Sense::hover());
            let bar = Rect::from_min_size(Pos2::new(bar.left() + 10.0, bar.top()), Vec2::new(w - 20.0, 3.0));
            ui.painter().rect_filled(bar, CornerRadius::same(2), pal.surface3);
            let mut f = bar;
            f.set_width((bar.width() * used).max(2.0));
            let c = if used > 0.95 {
                pal.crit
            } else if used > 0.85 {
                pal.warn
            } else {
                pal.accent
            };
            ui.painter().rect_filled(f, CornerRadius::same(2), c);
        }
        rect
    }

    /// A folder's item with its arrow, and its subfolders under it when open.
    #[allow(clippy::too_many_arguments)]
    fn tree_item(
        &mut self,
        ui: &mut egui::Ui,
        it: Item,
        path: &Path,
        current: &Loc,
        pal: &Palette,
        clicks: &mut Vec<Click>,
        hidden: bool,
        ctx: &egui::Context,
        split: bool,
    ) {
        self.tree_item_lit(ui, it, path, current, pal, clicks, hidden, ctx, split, false);
    }

    /// `tree_item` lit as the one shown when `lit` (a connection whose folder the pane
    /// shows); its response.
    #[allow(clippy::too_many_arguments)]
    fn tree_item_lit(
        &mut self,
        ui: &mut egui::Ui,
        mut it: Item,
        path: &Path,
        current: &Loc,
        pal: &Palette,
        clicks: &mut Vec<Click>,
        hidden: bool,
        ctx: &egui::Context,
        split: bool,
        lit: bool,
    ) -> egui::Response {
        let open = self.side_tree.is_open(path);
        if !it.gone {
            it.arrow = Some(open);
        }
        if open {
            // the arrow's state, shown before the list is known
            let _ = self.side_tree.kids(path, ctx);
        }
        let depth = it.depth;
        let leaf = self.side_tree.leaf(path, hidden);
        let resp = item_ex(ui, it, current, pal, clicks, lit, leaf);
        if !open {
            return resp;
        }
        let pad = 10.0 + (depth.min(8) + 1) as f32 * 12.0;
        let Some(kids) = self.side_tree.kids(path, ctx).cloned() else {
            tree_wait(ui, pal, pad, "…");
            return resp;
        };
        let shown: Vec<&String> = kids.iter().filter(|n| hidden || !n.starts_with('.')).collect();
        for name in shown.iter().take(TREE_MAX) {
            let p = path.join(name);
            let g = crate::icons::folder_glyph(name);
            let g = if g.is_empty() { G_FOLDER } else { g };
            let mut child = Item::new(g, name, Some(Loc::Dir(p.clone())));
            child.depth = depth + 1;
            child.menu = self.folder_rows(&p, split, true);
            self.tree_item(ui, child, &p, current, pal, clicks, hidden, ctx, split);
        }
        if shown.len() > TREE_MAX {
            tree_wait(ui, pal, pad, &trf("… and {} more", &[&(shown.len() - TREE_MAX)]));
        }
        resp
    }
}

/// "Move up" and "Move down" for the item at `i` of `n` (rynas's menus).
fn move_rows(rows: &mut Vec<Row>, g: Group, i: usize, n: usize) {
    if i > 0 {
        rows.push(act("@up", tr("Move up"), Click::Reorder(g, i, i - 1, false)));
    }
    if i + 1 < n {
        rows.push(act("@down", tr("Move down"), Click::Reorder(g, i, i + 1, true)));
    }
}

/// A sidebar menu on `resp`; "Icon…" opens its picker beside `rect`.
fn menu(resp: &egui::Response, pal: &Palette, rows: &[Row], rect: Rect, clicks: &mut Vec<Click>) {
    if rows.is_empty() {
        return;
    }
    resp.context_menu(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut sep = false;
        for (i, row) in rows.iter().enumerate() {
            match row {
                Row::Sep => sep = i > 0,
                Row::Off(icon, label) => {
                    if sep {
                        ui.separator();
                        sep = false;
                    }
                    ui.add_enabled_ui(false, |ui| widgets::menu_row(ui, pal, icon, label, "", false));
                }
                Row::Act(icon, label, c, danger) => {
                    if sep {
                        ui.separator();
                        sep = false;
                    }
                    if widgets::menu_row(ui, pal, icon, label, "", *danger).clicked() {
                        clicks.push(match c {
                            Click::Icon(p, _) => Click::Icon(p.clone(), rect),
                            Click::ConnIcon(id, _) => Click::ConnIcon(id.clone(), rect),
                            c => c.clone(),
                        });
                        ui.close();
                    }
                }
            }
        }
    });
}

/// Where a dragged item lands (`.fav-before`, `.fav-after`): a 2 px accent line at the top
/// or the bottom of `rect`.
fn insertion_line(ui: &egui::Ui, pal: &Palette, rect: Rect, after: bool) {
    let y = if after { rect.bottom() - 2.0 } else { rect.top() };
    ui.painter().rect_filled(Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), 2.0)), CornerRadius::same(1), pal.accent);
}

/// What is dragged, by the pointer.
fn ghost(ctx: &egui::Context, pal: &Palette, text: &str) {
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let Some(p) = ctx.pointer_latest_pos() else { return };
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("side-ghost")));
    let g = painter.layout_no_wrap(text.to_string(), FontId::proportional(13.0), pal.text);
    let r = Rect::from_min_size(p + Vec2::new(14.0, 6.0), g.size() + Vec2::new(16.0, 8.0));
    painter.rect(r, CornerRadius::same(6), pal.surface2, Stroke::new(1.0, pal.border_strong), StrokeKind::Outside);
    painter.galley(r.min + Vec2::new(8.0, 4.0), g, pal.text);
}

/// A hint in a section (`.hint` with 2 px × 10 px of padding).
fn hint(ui: &mut egui::Ui, pal: &Palette, text: &str) {
    egui::Frame::NONE.inner_margin(egui::Margin { left: 10, right: 10, top: 2, bottom: 6 }).show(ui, |ui| {
        widgets::hint(ui, pal, text);
    });
}

/// "…" while a folder's subfolders are read, or how many more there are (`.tree-wait`).
fn tree_wait(ui: &mut egui::Ui, pal: &Palette, pad: f32, text: &str) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::hover());
    ui.painter().text(Pos2::new(r.left() + pad, r.center().y), Align2::LEFT_CENTER, text, FontId::proportional(12.0), pal.subtle);
}

fn item(ui: &mut egui::Ui, it: Item, current: &Loc, pal: &Palette, clicks: &mut Vec<Click>) -> egui::Response {
    item_ex(ui, it, current, pal, clicks, false, false)
}

/// One item (`.side-item`): 6 px × 10 px of padding, the icon in 18 px, 9 px, the name at
/// 14 px in the text colour and a faint line under it; a tree item (`.tree-item`) is
/// shorter, at 12.5 px, further in by 12 px for each level. An item of a list reorders by
/// dragging (after a few pixels, so a click stays a click), a line showing where it lands.
fn item_ex(ui: &mut egui::Ui, mut it: Item, current: &Loc, pal: &Palette, clicks: &mut Vec<Click>, lit: bool, leaf: bool) -> egui::Response {
    // its description under the name, in place of the server's address of a connection
    let key = match &it.loc {
        Some(Loc::Dir(p)) => Some(p.as_path()),
        _ => it.icon_key.as_deref(),
    };
    if !it.gone
        && let Some(d) = key.and_then(folder_description)
    {
        it.sub = Some(d);
    }
    let tree = it.depth > 0;
    let (font, icon, pad_y) = if tree { (12.5, 13.0, 3.0) } else { (14.0, 15.0, 6.0) };
    let line = if tree { 18.0 } else { 20.0 };
    let sub_h = if it.sub.is_some() { 15.0 } else { 0.0 };
    let h = pad_y * 2.0 + line + sub_h;
    let sense = if it.slot.is_some() { Sense::click_and_drag() } else { Sense::click() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), sense);
    // the arrow and the button on the right sense what the item senses: a click-only
    // button over a draggable item would leave the drag to the item (egui's hit test); the
    // button shows while the pointer is in the item, also while it presses the button
    if let Some((g, i)) = it.slot {
        resp.dnd_set_drag_payload(SideDrag::Item(g, i));
        if resp.dragged() {
            ghost(ui.ctx(), pal, it.label);
        }
    }
    let pointer_y = ui.ctx().pointer_latest_pos().map(|p| p.y);
    // an item of the same list dragged over it: before or after it
    let mut line_at: Option<bool> = None;
    if let Some((g, i)) = it.slot
        && let Some(d) = resp.dnd_hover_payload::<SideDrag>()
        && let SideDrag::Item(dg, from) = &*d
        && *dg == g
    {
        let after = pointer_y.is_some_and(|y| y > rect.center().y);
        line_at = Some(after);
        let from = *from;
        if resp.dnd_release_payload::<SideDrag>().is_some() {
            clicks.push(Click::Reorder(g, from, i, after));
        }
    }
    // folders of the list at the top or bottom edge of a favorite: favorites there
    let mut fav_insert = false;
    if let (Some((Group::Fav, i)), Some(dirs), Some(y)) = (it.slot, it.drop_dirs, pointer_y)
        && resp.dnd_hover_payload::<DragPayload>().is_some()
    {
        let edge = rect.height() * 0.25;
        let after = if y < rect.top() + edge {
            Some(false)
        } else if y > rect.bottom() - edge || it.gone {
            Some(y > rect.center().y)
        } else {
            None
        };
        if let Some(after) = after {
            fav_insert = true;
            line_at = Some(after);
            if resp.dnd_release_payload::<DragPayload>().is_some() {
                clicks.push(Click::AddFavorites(dirs.to_vec(), Some(i + usize::from(after))));
            }
        }
    }
    let active = lit || it.loc.as_ref() == Some(current);
    let drop_target = match &it.loc {
        Some(Loc::Dir(p)) => Some(p.clone()),
        Some(Loc::Trash) => Some(PathBuf::from("trash:")),
        Some(Loc::Recent) | None => None,
    };
    let hovering_drop = !fav_insert && drop_target.is_some() && resp.dnd_hover_payload::<DragPayload>().is_some();
    // a place held over springs open in the pane, as a click would open it (spring.rs):
    // a folder that is there, not the trash, not the one the pane shows already
    let mut lit = hovering_drop;
    if hovering_drop
        && !it.gone
        && let Some(Loc::Dir(p)) = &it.loc
        && let Some(d) = resp.dnd_hover_payload::<DragPayload>()
        && crate::spring::can_open(&d.paths, p, current.path())
    {
        let (on, open) = crate::spring::hold(ui.ctx(), resp.id.with(p));
        lit = on;
        if open {
            clicks.push(Click::Go(Loc::Dir(p.clone())));
        }
    }
    let radius = CornerRadius::same(7);
    if lit {
        ui.painter().rect(rect, radius, pal.accent_soft(), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
    } else if active {
        ui.painter().rect_filled(rect, radius, pal.accent_soft());
        let bar = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 7.0), Pos2::new(rect.left() + 3.0, rect.bottom() - 7.0));
        ui.painter().rect_filled(bar, CornerRadius::same(2), pal.accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, radius, pal.surface2);
    }
    if let Some(after) = line_at {
        insertion_line(ui, pal, rect, after);
    }
    let left = rect.left() + 10.0 + it.depth.min(8) as f32 * 12.0;
    let cy = rect.top() + pad_y + line / 2.0;
    // the arrow that lists the subfolders (`.si-tree`), 14 px, 6 px into the padding
    let mut x = left;
    let mut arrow_clicked = false;
    if let Some(open) = it.arrow {
        let ar = Rect::from_min_size(Pos2::new(left - 6.0, cy - 7.0), Vec2::splat(14.0));
        if !leaf {
            let aresp = ui.interact(ar, resp.id.with("si-tree"), sense).on_hover_text(tr("Subfolders"));
            if aresp.hovered() {
                ui.painter().rect_filled(ar, CornerRadius::same(4), pal.surface3);
            }
            let c = if aresp.hovered() { pal.text } else { pal.subtle };
            crate::lineicons::paint_turned(ui.painter(), ar.center(), 11.0, "chev", c, if open { std::f32::consts::FRAC_PI_2 } else { 0.0 });
            arrow_clicked = aresp.clicked();
        }
        x = ar.right() - 5.0 + 9.0;
    }
    // a folder's icon chosen by hand (iconpick.rs)
    let (glyph, tint) = match &it.loc {
        Some(Loc::Dir(p)) => {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (crate::icons::dir_glyph(p, it.glyph), crate::icons::dir_color(p, &name, pal).unwrap_or(pal.t_blue))
        }
        _ => match &it.icon_key {
            Some(k) => (crate::icons::dir_glyph(k, it.glyph), crate::icons::dir_color(k, "", pal).unwrap_or(pal.t_blue)),
            None => (it.glyph, pal.t_blue),
        },
    };
    let dim = |c: Color32| if it.gone { c.gamma_multiply(0.45) } else { c };
    widgets::glyph(ui.painter(), Pos2::new(x + 9.0, cy), icon, glyph, dim(tint));
    let text_x = x + 18.0 + 9.0;
    let right_room = if it.extra.is_some() { 30.0 } else { 6.0 };
    let clip = Rect::from_min_max(Pos2::new(text_x, rect.top()), Pos2::new(rect.right() - right_room, rect.bottom()));
    let painter = ui.painter_at(clip);
    painter.text(Pos2::new(text_x, cy), Align2::LEFT_CENTER, it.label, FontId::proportional(font), dim(pal.text));
    if let Some(sub) = &it.sub {
        painter.text(Pos2::new(text_x, cy + line / 2.0 + 7.5), Align2::LEFT_CENTER, sub, FontId::proportional(11.0), pal.subtle);
    }
    // eject, disconnect, remove: a 20 px button on the right (`.si-eject`)
    let mut extra_clicked = false;
    if let Some(x) = &it.extra
        && (resp.hovered() || ui.rect_contains_pointer(rect) || matches!(x, Click::Unmount(..) | Click::Disconnect(_)))
    {
        let (glyph, tip) = match x {
            Click::Unmount(..) => (G_EJECT, tr("Unmount and power off")),
            Click::Disconnect(_) => (G_EJECT, tr("Disconnect")),
            Click::RemoveFavorite(_) => (G_CLOSE, tr("Remove from favorites")),
            _ => ("", ""),
        };
        if !glyph.is_empty() {
            let xr = Rect::from_center_size(Pos2::new(rect.right() - 16.0, cy), Vec2::splat(20.0));
            let xresp = ui.interact(xr, resp.id.with("side-x"), sense).on_hover_text(tip);
            if xresp.hovered() {
                ui.painter().rect_filled(xr, CornerRadius::same(5), pal.surface3);
            }
            widgets::glyph(ui.painter(), xr.center(), 13.0, glyph, if xresp.hovered() { pal.text } else { pal.subtle });
            extra_clicked = xresp.clicked();
        }
    }
    if arrow_clicked {
        if let Some(Loc::Dir(p)) = &it.loc {
            clicks.push(Click::Tree(p.clone()));
        } else if let Some(k) = &it.icon_key {
            // a connection: its shares or top folders under it
            clicks.push(Click::Tree(k.clone()));
        }
    } else if extra_clicked {
        if let Some(x) = it.extra {
            clicks.push(x);
        }
    } else if let Some(l) = &it.loc {
        if resp.clicked() {
            clicks.push(Click::Go(l.clone()));
        }
        if resp.middle_clicked() {
            clicks.push(Click::NewTab(l.clone()));
        }
        if hovering_drop && let Some(t) = &drop_target {
            crate::dnd::over(&resp, t);
        }
        if hovering_drop
            && let Some(t) = &drop_target
            && let Some(p) = resp.dnd_release_payload::<DragPayload>()
        {
            clicks.push(Click::Drop(t.clone(), p.paths.clone()));
        }
    }
    menu(&resp, pal, &it.menu, rect, clicks);
    if let Some(Loc::Dir(p)) = &it.loc
        && !resp.dragged()
    {
        return resp.on_hover_text(crate::vfs::display(p));
    }
    resp
}

fn descriptions() -> &'static std::sync::RwLock<std::collections::BTreeMap<String, String>> {
    static D: std::sync::OnceLock<std::sync::RwLock<std::collections::BTreeMap<String, String>>> = std::sync::OnceLock::new();
    D.get_or_init(Default::default)
}

/// The descriptions of the sidebar's items, as the settings have them.
pub fn set_descriptions(all: &std::collections::BTreeMap<String, String>) {
    *descriptions().write().unwrap() = all.clone();
}

fn description(p: &Path) -> Option<String> {
    let d = descriptions().read().unwrap();
    if d.is_empty() {
        return None;
    }
    d.get(p.to_string_lossy().as_ref()).cloned()
}

/// A folder's description: the one given in ryfile, or the comment of an SMB share.
pub fn folder_description(p: &Path) -> Option<String> {
    if let Some(d) = description(p) {
        return Some(d);
    }
    let (id, parts) = crate::vfs::split(p)?;
    if parts.len() != 1 {
        return None;
    }
    let c = crate::vfs::connection(&id)?;
    (c.kind == crate::conns::Kind::Smb).then(|| crate::remote::smb::remark(&c.host, &parts[0])).flatten()
}
