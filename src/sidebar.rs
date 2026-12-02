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

enum Click {
    Go(Loc),
    NewTab(Loc),
    Mount(String),
    Unmount(String, bool),
    RemoveFavorite(PathBuf),
    EmptyTrash,
    Drop(PathBuf, Vec<PathBuf>),
    NewConn,
    OpenConn(String, bool),
    EditConn(String),
    Disconnect(String),
    /// the icon picker for a folder, beside its row
    Icon(PathBuf, Rect),
    /// a folder's subfolders shown or hidden
    Tree(PathBuf),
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
}

impl<'a> Item<'a> {
    fn new(glyph: &'a str, label: &'a str, loc: Option<Loc>) -> Self {
        Item { glyph, label, sub: None, loc, arrow: None, depth: 0, extra: None, gone: false }
    }
}

impl App {
    pub fn draw_sidebar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let mut clicks: Vec<Click> = Vec::new();
        let current = self.pane().loc.clone();
        let ctx = self.ctx.clone();
        self.side_tree.receive();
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
                    // favorites: ryfile's and the GTK bookmarks every file manager shares
                    if self.cfg.show_favorites {
                        widgets::side_title(ui, &pal, tr("Favorites"), None);
                        let favs: Vec<(PathBuf, String, bool)> = self
                            .cfg
                            .favorites
                            .iter()
                            .map(|p| (p.clone(), p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()), true))
                            .chain(self.bookmarks.iter().filter(|(p, _)| !self.cfg.favorites.contains(p)).map(|(p, l)| (p.clone(), l.clone(), false)))
                            .collect();
                        if favs.is_empty() {
                            hint(ui, &pal, tr("Ctrl+D adds the open folder"));
                        }
                        for (p, label, ours) in favs {
                            let g = crate::icons::folder_glyph(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                            let exists = self.fav_ok.get(&p).copied().unwrap_or(true);
                            let mut it = Item::new(if exists { g } else { G_STAR }, &label, exists.then(|| Loc::Dir(p.clone())));
                            it.extra = if ours { Some(Click::RemoveFavorite(p.clone())) } else { None };
                            it.gone = !exists;
                            if !exists {
                                it.sub = Some(tr("not available").into());
                            }
                            self.tree_item(ui, it, &p, &current, &pal, &mut clicks, hidden, &ctx);
                        }
                    }
                    // places, with the space left on the home folder's drive
                    let home = fsx::home();
                    self.volume_title(ui, &pal, tr("Places"), self.usage.get(&home).copied());
                    self.tree_item(ui, Item::new(G_HOME, tr("Home"), Some(Loc::Dir(home.clone()))), &home, &current, &pal, &mut clicks, hidden, &ctx);
                    for (name, p) in self.user_dirs.clone() {
                        let g = crate::icons::folder_glyph(&name);
                        self.tree_item(ui, Item::new(g, &name, Some(Loc::Dir(p.clone()))), &p, &current, &pal, &mut clicks, hidden, &ctx);
                    }
                    let tg = if self.trash_empty { G_TRASH_EMPTY } else { G_TRASH_FULL };
                    let mut trash = Item::new(tg, tr("Trash"), Some(Loc::Trash));
                    trash.extra = Some(Click::EmptyTrash);
                    item(ui, trash, &current, &pal, &mut clicks);
                    let root = PathBuf::from("/");
                    self.tree_item(ui, Item::new(G_ROOT, tr("Root"), Some(Loc::Dir(root.clone()))), &root, &current, &pal, &mut clicks, hidden, &ctx);
                    // each drive under a title of its own, with its free space and a usage bar
                    let devices = self.devices.clone();
                    let mut others = Vec::new();
                    for d in devices {
                        let g = if d.network {
                            G_NET
                        } else if d.removable {
                            G_USB
                        } else {
                            G_DRIVE
                        };
                        let usage = d.mount.as_ref().and_then(|m| self.usage.get(m).copied());
                        match (&d.mount, usage) {
                            (Some(m), Some(u)) => {
                                self.volume_title(ui, &pal, &d.label, Some(u));
                                let mut it = Item::new(g, &d.label, Some(Loc::Dir(m.clone())));
                                it.extra = if d.removable { d.dev.clone().map(|x| Click::Unmount(x, true)) } else { None };
                                let m = m.clone();
                                self.tree_item(ui, it, &m, &current, &pal, &mut clicks, hidden, &ctx);
                            }
                            _ => others.push((d, g)),
                        }
                    }
                    // the network mounts, the drives not mounted, phones and cameras on USB (MTP)
                    let phones = crate::vfs::mtp_devices();
                    if !others.is_empty() || !phones.is_empty() {
                        widgets::side_title(ui, &pal, tr("Devices"), None);
                        for (d, g) in others {
                            match (&d.mount, &d.dev) {
                                (Some(m), _) => {
                                    let m = m.clone();
                                    self.tree_item(ui, Item::new(g, &d.label, Some(Loc::Dir(m.clone()))), &m, &current, &pal, &mut clicks, hidden, &ctx);
                                }
                                (None, Some(dev)) => {
                                    let mut it = Item::new(g, &d.label, None);
                                    it.sub = Some(tr("not mounted").into());
                                    it.gone = true;
                                    let r = item(ui, it, &current, &pal, &mut clicks);
                                    if r.clicked() {
                                        clicks.push(Click::Mount(dev.clone()));
                                    }
                                    r.on_hover_text(trf("{} · {} · not mounted: click to mount", &[dev, &d.fstype]));
                                }
                                _ => {}
                            }
                        }
                        for c in phones {
                            let connected = crate::vfs::is_connected(&c.id);
                            let mut it = Item::new(G_PHONE, &c.name, None);
                            it.sub = Some("USB".into());
                            it.extra = connected.then(|| Click::Disconnect(c.id.clone()));
                            let r = item(ui, it, &current, &pal, &mut clicks);
                            if r.clicked() {
                                clicks.push(Click::OpenConn(c.id.clone(), false));
                            }
                            if r.middle_clicked() {
                                clicks.push(Click::OpenConn(c.id.clone(), true));
                            }
                            r.on_hover_text(if connected { tr("Phone or camera on USB (MTP)") } else { tr("Phone or camera on USB (MTP): click to open; unlock it and allow file transfer") });
                        }
                    }
                    // the remote servers (SMB, SFTP), the + of the title adds one
                    let t = widgets::side_title(ui, &pal, tr("Connections"), None);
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
                        Loc::Trash => None,
                    };
                    for c in conns {
                        let connected = crate::vfs::is_connected(&c.id);
                        let mut it = Item::new(G_NET, &c.name, None);
                        it.sub = Some(if c.kind == crate::conns::Kind::Sftp { format!("SFTP · {}", c.host) } else { c.host.clone() });
                        it.extra = connected.then(|| Click::Disconnect(c.id.clone()));
                        // a click opens it where it starts (connecting on a thread): no loc here
                        let r = item_lit(ui, it, &current, &pal, &mut clicks, in_conn.as_deref() == Some(c.id.as_str()));
                        if r.clicked() {
                            clicks.push(Click::OpenConn(c.id.clone(), false));
                        }
                        if r.middle_clicked() {
                            clicks.push(Click::OpenConn(c.id.clone(), true));
                        }
                        let r = r.on_hover_text(c.uri());
                        r.context_menu(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if widgets::menu_row(ui, &pal, "@rename", tr("Edit connection…"), "", false).clicked() {
                                clicks.push(Click::EditConn(c.id.clone()));
                                ui.close();
                            }
                            if connected && widgets::menu_row(ui, &pal, "@eject", tr("Disconnect"), "", false).clicked() {
                                clicks.push(Click::Disconnect(c.id.clone()));
                                ui.close();
                            }
                        });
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
                Click::Tree(p) => self.side_tree.toggle(&p),
                Click::Mount(dev) => {
                    self.toast(trf("Mounting {}…", &[&dev]), false);
                    self.in_background(move || match crate::devices::mount(&dev) {
                        Ok(p) => vec![crate::app::BgDone::Reload, crate::app::BgDone::Navigate(p)],
                        Err(e) => vec![crate::app::BgDone::Toast(trf("Cannot mount {}: {}", &[&dev, &e]), true)],
                    });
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
                Click::RemoveFavorite(p) => self.toggle_favorite(p),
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
                Click::Disconnect(id) => {
                    let root = crate::conns::join(&id, &[]);
                    for t in &mut self.tabs {
                        for p in &mut t.panes {
                            if p.dir().is_some_and(|d| d.starts_with(&root)) {
                                p.go(Loc::Dir(fsx::home()), &ctx);
                            }
                        }
                    }
                    crate::vfs::disconnect(&id);
                }
                Click::EmptyTrash => self.dialog = crate::app::Dialog::ConfirmEmptyTrash,
                Click::Icon(p, anchor) => self.pick_icon(p, anchor),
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
            }
        }
    }

    /// A section title for a drive (`.vol-title`): its free space on the right, a usage
    /// bar under it (amber past 85 %, red past 95 %).
    fn volume_title(&self, ui: &mut egui::Ui, pal: &Palette, title: &str, usage: Option<(u64, u64)>) {
        let free = usage.filter(|(_, t)| *t > 0).map(|(f, _)| fsx::human(f));
        let r = widgets::side_title(ui, pal, title, free.as_deref());
        if let Some((free, total)) = usage.filter(|(_, t)| *t > 0) {
            ui.interact(r, ui.scope_id().with(("vol", title)), Sense::hover()).on_hover_text(trf("{} free of {}", &[&fsx::human(free), &fsx::human(total)]));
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
    }

    /// A folder's item with its arrow, and its subfolders under it when open.
    #[allow(clippy::too_many_arguments)]
    fn tree_item(&mut self, ui: &mut egui::Ui, mut it: Item, path: &Path, current: &Loc, pal: &Palette, clicks: &mut Vec<Click>, hidden: bool, ctx: &egui::Context) {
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
        item_ex(ui, it, current, pal, clicks, false, leaf);
        if !open {
            return;
        }
        let pad = 10.0 + (depth.min(8) + 1) as f32 * 12.0;
        let Some(kids) = self.side_tree.kids(path, ctx).cloned() else {
            tree_wait(ui, pal, pad, "…");
            return;
        };
        let shown: Vec<&String> = kids.iter().filter(|n| hidden || !n.starts_with('.')).collect();
        for name in shown.iter().take(TREE_MAX) {
            let p = path.join(name);
            let g = crate::icons::folder_glyph(name);
            let g = if g.is_empty() { G_FOLDER } else { g };
            let mut child = Item::new(g, name, Some(Loc::Dir(p.clone())));
            child.depth = depth + 1;
            self.tree_item(ui, child, &p, current, pal, clicks, hidden, ctx);
        }
        if shown.len() > TREE_MAX {
            tree_wait(ui, pal, pad, &trf("… and {} more", &[&(shown.len() - TREE_MAX)]));
        }
    }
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

/// `item` lit as the one shown when `lit` (a connection whose folder the pane shows).
fn item_lit(ui: &mut egui::Ui, it: Item, current: &Loc, pal: &Palette, clicks: &mut Vec<Click>, lit: bool) -> egui::Response {
    item_ex(ui, it, current, pal, clicks, lit, false)
}

/// One item (`.side-item`): 6 px × 10 px of padding, the icon in 18 px, 9 px, the name at
/// 14 px in the text colour and a faint line under it; a tree item (`.tree-item`) is
/// shorter, at 12.5 px, further in by 12 px for each level.
fn item_ex(ui: &mut egui::Ui, it: Item, current: &Loc, pal: &Palette, clicks: &mut Vec<Click>, lit: bool, leaf: bool) -> egui::Response {
    let tree = it.depth > 0;
    let (font, icon, pad_y) = if tree { (12.5, 13.0, 3.0) } else { (14.0, 15.0, 6.0) };
    let line = if tree { 18.0 } else { 20.0 };
    let sub_h = if it.sub.is_some() { 15.0 } else { 0.0 };
    let h = pad_y * 2.0 + line + sub_h;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
    let active = lit || it.loc.as_ref() == Some(current);
    let drop_target = match &it.loc {
        Some(Loc::Dir(p)) => Some(p.clone()),
        Some(Loc::Trash) => Some(PathBuf::from("trash:")),
        None => None,
    };
    let hovering_drop = drop_target.is_some() && resp.dnd_hover_payload::<DragPayload>().is_some();
    let radius = CornerRadius::same(7);
    if hovering_drop {
        ui.painter().rect(rect, radius, pal.accent_soft(), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
    } else if active {
        ui.painter().rect_filled(rect, radius, pal.accent_soft());
        let bar = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 7.0), Pos2::new(rect.left() + 3.0, rect.bottom() - 7.0));
        ui.painter().rect_filled(bar, CornerRadius::same(2), pal.accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, radius, pal.surface2);
    }
    let left = rect.left() + 10.0 + it.depth.min(8) as f32 * 12.0;
    let cy = rect.top() + pad_y + line / 2.0;
    // the arrow that lists the subfolders (`.si-tree`), 14 px, 6 px into the padding
    let mut x = left;
    let mut arrow_clicked = false;
    if let Some(open) = it.arrow {
        let ar = Rect::from_min_size(Pos2::new(left - 6.0, cy - 7.0), Vec2::splat(14.0));
        if !leaf {
            let aresp = ui.interact(ar, resp.id.with("si-tree"), Sense::click()).on_hover_text(tr("Subfolders"));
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
        _ => (it.glyph, pal.t_blue),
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
        && (resp.hovered() || matches!(x, Click::Unmount(..) | Click::Disconnect(_)))
    {
        let (glyph, tip) = match x {
            Click::Unmount(..) => (G_EJECT, tr("Unmount and power off")),
            Click::Disconnect(_) => (G_EJECT, tr("Disconnect")),
            Click::RemoveFavorite(_) => (G_CLOSE, tr("Remove from favorites")),
            _ => ("", ""),
        };
        if !glyph.is_empty() {
            let xr = Rect::from_center_size(Pos2::new(rect.right() - 16.0, cy), Vec2::splat(20.0));
            let xresp = ui.interact(xr, resp.id.with("side-x"), Sense::click()).on_hover_text(tip);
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
        if let Some(t) = &drop_target
            && let Some(p) = resp.dnd_release_payload::<DragPayload>()
        {
            clicks.push(Click::Drop(t.clone(), p.paths.clone()));
        }
        if matches!(l, Loc::Trash) && resp.secondary_clicked() {
            clicks.push(Click::EmptyTrash);
        }
        // the folder's menu: its icon (rynas's sidebar menu, "Icon…")
        if let Loc::Dir(p) = l {
            resp.context_menu(|ui| {
                if widgets::menu_row(ui, pal, "@palette", tr("Icon…"), "", false).clicked() {
                    clicks.push(Click::Icon(p.clone(), rect));
                    ui.close();
                }
            });
        }
    }
    if let Some(Loc::Dir(p)) = &it.loc {
        return resp.on_hover_text(crate::vfs::display(p));
    }
    resp
}
