//! One pane: a folder (or the trash, a flat view, a search) with its history,
//! selection and cursor; read on a background thread and kept live with inotify.
//! Drawn as the eza-style list (folders open in place, `tree`), as a grid of thumbnails
//! or as Miller columns (`columns`).

mod columns;
mod groups;
mod tree;

use crate::config::{Config, GroupBy, ViewMode};
use crate::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use crate::fsx::{self, Entry, SortKey};
use crate::i18n::{tr, trf};
use crate::icons;
use crate::theme::Palette;
use crate::thumbs::Thumbs;
use notify::Watcher;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[cfg(test)]
pub(crate) use groups::titles as group_titles;

/// The height of a list row for the text size and density settings (26 at the defaults).
pub fn row_h(cfg: &Config) -> f32 {
    use crate::config::{Density, TextSize};
    match (cfg.text_size, cfg.density) {
        (TextSize::Small, Density::Normal) => 24.0,
        (TextSize::Small, Density::Compact) => 21.0,
        (TextSize::Normal, Density::Normal) => 26.0,
        (TextSize::Normal, Density::Compact) => 22.0,
        (TextSize::Large, Density::Normal) => 30.0,
        (TextSize::Large, Density::Compact) => 26.0,
    }
}

/// The size of the names in the list for the text size setting, and of the columns.
pub fn text_px(cfg: &Config) -> (f32, f32) {
    match cfg.text_size {
        crate::config::TextSize::Small => (13.0, 11.5),
        crate::config::TextSize::Normal => (14.0, 12.5),
        crate::config::TextSize::Large => (16.0, 14.0),
    }
}

/// (selection size, load generation, entries, folder sizes) → (selected items, bytes)
type SelCache = ((usize, u64, usize, usize, u64), (usize, u64));
const SEARCH_LIMIT: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Loc {
    Dir(PathBuf),
    Trash,
    /// the files used lately (recent.rs), a file chooser's place
    Recent,
}

impl Loc {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Loc::Dir(p) => Some(p),
            Loc::Trash | Loc::Recent => None,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Loc::Dir(p) if p == &fsx::home() => tr("Home").into(),
            Loc::Dir(p) if crate::vfs::is_remote(p) && crate::vfs::split(p).is_some_and(|(_, v)| v.is_empty()) => crate::vfs::conn_name(p).unwrap_or_default(),
            Loc::Dir(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into()),
            Loc::Trash => tr("Trash").into(),
            Loc::Recent => tr("Recent").into(),
        }
    }

    /// The connection a folder is on, by name; not at its root, whose title is that name.
    pub fn server(&self) -> Option<String> {
        let p = self.path()?;
        let (_, parts) = crate::vfs::split(p)?;
        if parts.is_empty() { None } else { crate::vfs::conn_name(p) }
    }
}

/// How a pane went to another folder, for the navigation lock (link.rs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Go,
    Back,
    Forward,
}

/// What is being dragged inside ryfile.
#[derive(Clone, Debug)]
pub struct DragPayload {
    pub paths: Vec<PathBuf>,
}

pub enum Event {
    Open(PathBuf),
    Context(Option<PathBuf>),
    Drop {
        target: PathBuf,
        paths: Vec<PathBuf>,
    },
    Focus,
    Preview(PathBuf),
    /// the edge of a column dragged: the new widths, by `Col::key`
    ColWidths(Vec<(&'static str, f32)>),
    /// the column back to its own width
    ColReset(&'static str),
    /// the edge released: the widths are saved
    ColDone,
    /// a column shown or hidden from the header's menu, by `Col::key`
    ColToggle(&'static str),
    /// the list grouped another way, from the header's menu
    Group(GroupBy),
}

enum LoadMsg {
    Batch { generation: u64, entries: Vec<Entry>, done: bool, error: Option<String> },
}

pub struct RenameEdit {
    pub path: PathBuf,
    pub text: String,
    pub fresh: bool,
}

pub struct Pane {
    pub loc: Loc,
    back: Vec<Loc>,
    fwd: Vec<Loc>,
    pub entries: Vec<Entry>,
    pub visible: Vec<usize>,
    pub selected: HashSet<PathBuf>,
    pub cursor: usize,
    anchor: Option<usize>,
    pub filter: String,
    pub filter_open: bool,
    pub filter_focus: bool,
    /// the folder lit by the arrows in the list of `]` (fayt.rs)
    pub jump_lit: usize,
    /// The filter box searches the subfolders (its icon is lit), as SynoFile's and rynas's do
    pub sub_mode: bool,
    /// When the search of what was typed starts (a pause in the typing)
    pub search_due: Option<Instant>,
    pub search: Option<String>,
    /// the advanced search (search.rs) the results come from; `search` holds its label
    pub adv: Option<Arc<crate::search::Matcher>>,
    /// stops the advanced search's thread; the items it has looked at
    adv_cancel: Arc<AtomicBool>,
    pub adv_seen: Arc<AtomicUsize>,
    pub flat: bool,
    pub view: ViewMode,
    pub sort: SortKey,
    pub ascending: bool,
    /// the list view's groups (groups.rs)
    pub group: GroupBy,
    /// the rows of the grouped list, and the row of each item shown
    rows: Vec<groups::Row>,
    vis_row: Vec<usize>,
    /// the groups folded, by folder, grouping and title (kept while ryfile runs)
    folded: HashSet<(Loc, GroupBy, String)>,
    /// the Git column: the states of the folder, the listing they were asked for
    git: Option<(PathBuf, Arc<crate::git::Status>)>,
    git_rx: Option<Receiver<(PathBuf, Option<crate::git::Status>)>>,
    git_for: u64,
    /// sorted by a media column: the answers seen, and when it sorted again
    media_seen: u64,
    media_sorted: Instant,
    pub loading: bool,
    pub error: Option<String>,
    generation: u64,
    rx: Option<Receiver<LoadMsg>>,
    watcher: Option<notify::RecommendedWatcher>,
    dirty: Arc<AtomicBool>,
    last_load: Instant,
    pub scroll_to_cursor: bool,
    pub rename: Option<RenameEdit>,
    pub path_edit: Option<String>,
    pub select_after: Option<Vec<PathBuf>>,
    /// the folder a drag held over has sprung open (spring.rs): opened after the frame
    spring_to: Option<PathBuf>,
    rubber: Option<Pos2>,
    pub restore_cursor: Option<PathBuf>,
    pub free: Option<(u64, u64)>,
    keep_old: bool,
    sel_cache: std::cell::Cell<Option<SelCache>>,
    watched: Option<PathBuf>,
    load_took: Duration,
    rubber_base: HashSet<PathBuf>,
    rubber_rect: Option<Rect>,
    /// set by the rename box: Some(true) commit, Some(false) cancel
    pub rename_commit: Option<bool>,
    /// `entries[..top_len]` are the folder's own items; the items of the folders opened in
    /// place follow them, rebuilt by `refresh`
    top_len: usize,
    /// the folders opened in place: their items, None while they are read
    pub tree: HashMap<PathBuf, Option<Vec<Entry>>>,
    /// how far in each entry is (by index in `entries`)
    depth: Vec<u16>,
    /// the lines of the tree, for each visible row (tree.rs, `branches_of`)
    branches: Vec<u8>,
    tree_gen: u64,
    tree_tx: Sender<tree::TreeMsg>,
    tree_rx: Receiver<tree::TreeMsg>,
    /// folder sizes computed on demand: bytes, and whether some of it could not be read
    pub dir_sizes: HashMap<PathBuf, (u64, bool)>,
    sizes_rx: Option<Receiver<(PathBuf, u64, bool)>>,
    sizes_cancel: Arc<AtomicBool>,
    /// what is inside the folders shown with an arrow, as Dolphin counts them: (something
    /// not hidden, something hidden); an empty folder loses its arrow
    kids: HashMap<PathBuf, (bool, bool)>,
    /// which counting the answers belong to: a new folder or a new filter counts again
    kids_gen: u64,
    /// folders counted or being counted since the last load, and those waiting for it
    kids_asked: HashSet<PathBuf>,
    kids_queue: Vec<PathBuf>,
    kids_tx: Sender<(u64, PathBuf, (bool, bool))>,
    kids_rx: Receiver<(u64, PathBuf, (bool, bool))>,
    /// letters typed to jump to a name, and when the last one came
    typeahead: (String, Instant),
    cols: columns::ColState,
    /// the folder, view and sort last seen by the per-folder memory (`views.rs`)
    pub view_seen: Option<(Loc, ViewMode, SortKey, bool, GroupBy)>,
    /// a file chooser's filter (chooser.rs): the items it leaves out are not listed
    pub only: Option<Only>,
    /// the last move to another place and where it came from: taken by the navigation lock
    pub moved: Option<(Step, Loc)>,
    /// what the navigation lock could not follow here, shown muted in the path bar
    pub notice: Option<String>,
}

/// Which items a pane lists, by name and whether they are folders.
pub type Only = std::sync::Arc<dyn Fn(&str, bool) -> bool + Send + Sync>;

impl Pane {
    pub fn new(loc: Loc, cfg: &Config) -> Self {
        let (tree_tx, tree_rx) = channel();
        let (kids_tx, kids_rx) = channel();
        Pane {
            loc,
            back: Vec::new(),
            fwd: Vec::new(),
            entries: Vec::new(),
            visible: Vec::new(),
            selected: HashSet::new(),
            cursor: 0,
            anchor: None,
            filter: String::new(),
            filter_open: false,
            filter_focus: false,
            jump_lit: 0,
            sub_mode: false,
            search_due: None,
            search: None,
            adv: None,
            adv_cancel: Arc::new(AtomicBool::new(false)),
            adv_seen: Arc::new(AtomicUsize::new(0)),
            flat: false,
            view: cfg.view,
            sort: cfg.sort,
            ascending: cfg.ascending,
            group: cfg.group_by,
            rows: Vec::new(),
            vis_row: Vec::new(),
            folded: HashSet::new(),
            git: None,
            git_rx: None,
            git_for: 0,
            media_seen: 0,
            media_sorted: Instant::now(),
            loading: false,
            error: None,
            generation: 0,
            rx: None,
            watcher: None,
            dirty: Arc::new(AtomicBool::new(false)),
            last_load: Instant::now(),
            scroll_to_cursor: false,
            rename: None,
            path_edit: None,
            select_after: None,
            spring_to: None,
            rubber: None,
            restore_cursor: None,
            free: None,
            keep_old: false,
            sel_cache: std::cell::Cell::new(None),
            watched: None,
            load_took: Duration::ZERO,
            rubber_base: HashSet::new(),
            rubber_rect: None,
            rename_commit: None,
            top_len: 0,
            tree: HashMap::new(),
            depth: Vec::new(),
            branches: Vec::new(),
            tree_gen: 0,
            tree_tx,
            tree_rx,
            dir_sizes: HashMap::new(),
            sizes_rx: None,
            sizes_cancel: Arc::new(AtomicBool::new(false)),
            kids: HashMap::new(),
            kids_asked: HashSet::new(),
            kids_queue: Vec::new(),
            kids_tx,
            kids_rx,
            kids_gen: 0,
            typeahead: (String::new(), Instant::now() - Duration::from_secs(10)),
            cols: columns::ColState::default(),
            view_seen: None,
            only: None,
            moved: None,
            notice: None,
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.loc.path()
    }

    pub fn title(&self) -> String {
        if let Some(q) = &self.search {
            return trf("Search: {}", &[q]);
        }
        self.loc.title()
    }

    // ---- navigation ----

    pub fn go(&mut self, loc: Loc, ctx: &egui::Context) {
        if loc == self.loc && self.search.is_none() && !self.flat {
            self.reload(ctx);
            return;
        }
        let old = std::mem::replace(&mut self.loc, loc);
        self.back.push(old.clone());
        self.fwd.clear();
        self.moved = Some((Step::Go, old.clone()));
        self.entered(Some(old), ctx);
    }

    fn entered(&mut self, from: Option<Loc>, ctx: &egui::Context) {
        self.selected.clear();
        self.filter.clear();
        self.filter_open = false;
        self.sub_mode = false;
        self.search_due = None;
        self.search = None;
        self.adv = None;
        self.flat = false;
        self.cursor = 0;
        self.anchor = None;
        self.rename = None;
        self.path_edit = None;
        self.notice = None;
        // coming back up: the folder we were in gets the cursor
        self.restore_cursor = match (from, &self.loc) {
            (Some(Loc::Dir(old)), Loc::Dir(new)) if old.parent() == Some(new.as_path()) => Some(old),
            _ => None,
        };
        self.entries.clear();
        self.top_len = 0;
        self.visible.clear();
        self.tree.clear();
        self.tree_gen += 1;
        self.kids_gen += 1;
        self.kids.clear();
        self.kids_asked.clear();
        self.kids_queue.clear();
        self.dir_sizes.clear();
        self.sizes_cancel.store(true, Ordering::SeqCst);
        self.sizes_rx = None;
        self.git = None;
        self.git_rx = None;
        self.reload(ctx);
    }

    pub fn go_back(&mut self, ctx: &egui::Context) {
        if let Some(l) = self.back.pop() {
            let old = std::mem::replace(&mut self.loc, l);
            self.fwd.push(old.clone());
            self.moved = Some((Step::Back, old.clone()));
            self.entered(Some(old), ctx);
        }
    }

    pub fn go_forward(&mut self, ctx: &egui::Context) {
        if let Some(l) = self.fwd.pop() {
            let old = std::mem::replace(&mut self.loc, l);
            self.back.push(old.clone());
            self.moved = Some((Step::Forward, old.clone()));
            self.entered(Some(old), ctx);
        }
    }

    pub fn go_up(&mut self, ctx: &egui::Context) {
        if self.search.is_some() || self.flat {
            self.search = None;
            self.adv = None;
            self.flat = false;
            self.sub_mode = false;
            self.search_due = None;
            self.filter.clear();
            self.filter_open = false;
            self.reload(ctx);
            return;
        }
        if let Loc::Dir(p) = &self.loc
            && let Some(parent) = p.parent()
        {
            let parent = parent.to_path_buf();
            self.go(Loc::Dir(parent), ctx);
        }
    }

    /// The places gone back and forward from, the latest first.
    pub fn history(&self) -> impl Iterator<Item = &Loc> {
        self.back.iter().rev().chain(self.fwd.iter().rev())
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn can_forward(&self) -> bool {
        !self.fwd.is_empty()
    }

    // ---- loading ----

    /// Lists only what `only` lets through (a file chooser's filter); the folders' arrows are
    /// counted again with it.
    pub fn set_only(&mut self, only: Option<Only>) {
        self.only = only;
        self.kids_gen += 1;
        self.kids.clear();
        self.kids_asked.clear();
        self.kids_queue.clear();
    }

    pub fn reload(&mut self, ctx: &egui::Context) {
        // the first batch of the new load replaces what is shown (no flash of an empty list)
        self.keep_old = true;
        // counted again as they show, the old counts kept until then (no arrows flashing)
        self.kids_asked.clear();
        self.generation += 1;
        let generation = self.generation;
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.loading = true;
        self.error = None;
        self.last_load = Instant::now();
        self.dirty.store(false, Ordering::SeqCst);
        let loc = self.loc.clone();
        let search = self.search.clone();
        let flat = self.flat;
        let c = ctx.clone();
        // a search still running for the last load stops
        self.adv_cancel.store(true, Ordering::Relaxed);
        self.adv_cancel = Arc::new(AtomicBool::new(false));
        self.adv_seen = Arc::new(AtomicUsize::new(0));
        let adv = if search.is_some() { self.adv.clone().map(|m| (m, self.adv_cancel.clone(), self.adv_seen.clone())) } else { None };
        self.watch(ctx);
        self.reload_tree(ctx);
        if self.view == ViewMode::Columns
            && let Some(d) = self.loc.path()
        {
            self.cols.refresh_inside(d, ctx);
        }
        if let Some(d) = self.dir() {
            // no free space in an archive (rynas's)
            self.free = if crate::vfs::is_remote(d) || crate::arcfs::in_archive(d) || crate::arcfs::locate(d).is_some() { None } else { fsx::space(d) };
        }
        std::thread::spawn(move || {
            if let (Loc::Dir(d), Some((m, cancel, seen))) = (&loc, adv) {
                walk_adv(d, &m, &cancel, &seen, generation, &tx, &c);
                c.request_repaint();
                return;
            }
            match (&loc, search, flat) {
                (Loc::Trash, _, _) => {
                    let _ = tx.send(LoadMsg::Batch { generation, entries: crate::trash::list(), done: true, error: None });
                }
                (Loc::Recent, _, _) => {
                    // newest first, each with the folder it is in, as a search lists them
                    let entries = crate::recent::list()
                        .into_iter()
                        .filter_map(|i| {
                            let mut e = Entry::read(&i.path).ok()?;
                            e.rel = i.path.parent().map(fsx::tilde);
                            e.marks = crate::marks::read(&i.path).ok().flatten().map(Box::new);
                            Some(e)
                        })
                        .collect();
                    let _ = tx.send(LoadMsg::Batch { generation, entries, done: true, error: None });
                }
                (Loc::Dir(d), Some(q), _) => walk(d, Some(&q), generation, &tx, &c),
                (Loc::Dir(d), None, true) => walk(d, None, generation, &tx, &c),
                (Loc::Dir(d), None, false) => {
                    let l = fsx::list(d);
                    let _ = tx.send(LoadMsg::Batch { generation, entries: l.entries, done: true, error: l.error });
                }
            }
            c.request_repaint();
        });
    }

    fn watch(&mut self, ctx: &egui::Context) {
        let path = match &self.loc {
            Loc::Dir(p) if self.search.is_none() && !self.flat && !crate::vfs::is_remote(p) => p.clone(),
            Loc::Trash => crate::trash::home_trash().join("files"),
            Loc::Recent => crate::recent::file(),
            _ => {
                self.watcher = None;
                self.watched = None;
                return;
            }
        };
        if self.watcher.is_some() && self.watched.as_ref() == Some(&path) {
            return;
        }
        self.watcher = None;
        self.watched = Some(path.clone());
        let dirty = self.dirty.clone();
        let c = ctx.clone();
        let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res
                && !matches!(ev.kind, notify::EventKind::Access(_))
            {
                dirty.store(true, Ordering::SeqCst);
                c.request_repaint_after(Duration::from_millis(120));
            }
        });
        if let Ok(mut w) = w
            && w.watch(&path, notify::RecursiveMode::NonRecursive).is_ok()
        {
            self.watcher = Some(w);
        }
    }

    /// Takes in what the loader sent; reloads when the folder changed.
    pub fn poll(&mut self, cfg: &Config, ctx: &egui::Context) {
        // a folder that keeps changing (a copy into it) is read again at most every other
        // load time: a big folder is not re-read in a loop
        let wait = Duration::from_millis(150).max(self.load_took * 2);
        if self.dirty.load(Ordering::SeqCst) && !self.loading && self.last_load.elapsed() > wait {
            // keep the cursor on the same item across the reload
            self.restore_cursor = self.cursor_entry().map(|e| e.path.clone());
            self.reload_keep(ctx);
        }
        let mut changed = false;
        if let Some(rx) = &self.rx {
            while let Ok(LoadMsg::Batch { generation, entries, done, error }) = rx.try_recv() {
                if generation != self.generation {
                    continue;
                }
                if self.keep_old {
                    // the rows point at the old list: the cursor's item is kept by its path,
                    // and no row is left pointing past the new one (a shorter trash after a
                    // delete closed ryfile)
                    if self.restore_cursor.is_none() {
                        self.restore_cursor = self.cursor_entry().map(|e| e.path.clone());
                    }
                    self.visible.clear();
                    self.entries.clear();
                    self.top_len = 0;
                    self.keep_old = false;
                }
                self.entries.truncate(self.top_len);
                self.entries.extend(entries);
                self.top_len = self.entries.len();
                if error.is_some() {
                    self.error = error;
                }
                if done {
                    self.loading = false;
                    self.load_took = self.last_load.elapsed();
                }
                changed = true;
            }
        }
        if !self.loading {
            self.rx = None;
        }
        changed |= self.poll_tree();
        changed |= self.poll_sizes();
        changed |= self.poll_media(ctx);
        self.poll_git(cfg, ctx);
        self.poll_kids(ctx);
        self.cols.poll();
        if changed {
            self.refresh(cfg);
        }
    }

    /// The Git column: one `git status` for each listing of the folder, on a thread.
    fn poll_git(&mut self, cfg: &Config, ctx: &egui::Context) {
        if let Some(rx) = &self.git_rx
            && let Ok((dir, st)) = rx.try_recv()
        {
            self.git_rx = None;
            self.git = st.filter(|_| self.dir() == Some(dir.as_path())).map(|s| (dir, Arc::new(s)));
        }
        if !cfg.col_git || self.git_for == self.generation || self.git_rx.is_some() {
            return;
        }
        let Some(dir) = self.dir().map(Path::to_path_buf) else { return };
        self.git_for = self.generation;
        let (tx, rx) = channel();
        self.git_rx = Some(rx);
        let c = ctx.clone();
        let _ = std::thread::Builder::new().name("ryfile-git".into()).spawn(move || {
            let st = crate::git::status(&dir);
            let _ = tx.send((dir, st));
            c.request_repaint();
        });
    }

    /// A list sorted by a media column sorts again as their values come, at most a few
    /// times a second.
    fn poll_media(&mut self, ctx: &egui::Context) -> bool {
        if !matches!(self.sort, SortKey::Dimensions | SortKey::Duration) {
            return false;
        }
        let n = crate::mediacols::answers();
        if n == self.media_seen {
            return false;
        }
        if self.media_sorted.elapsed() < Duration::from_millis(400) {
            ctx.request_repaint_after(Duration::from_millis(400));
            return false;
        }
        self.media_seen = n;
        self.media_sorted = Instant::now();
        true
    }

    fn reload_keep(&mut self, ctx: &egui::Context) {
        self.keep_old = true;
        self.reload(ctx);
    }

    /// Filters, sorts and hides; keeps the selection and cursor where they were.
    pub fn refresh(&mut self, cfg: &Config) {
        let cur = self.restore_cursor.take().or_else(|| self.cursor_entry().map(|e| e.path.clone()));
        self.anchor = None;
        // the items of the folders opened in place are put back after the folder's own
        self.entries.truncate(self.top_len);
        let mut own = std::mem::take(&mut self.entries);
        self.sort_entries(&mut own, cfg);
        self.entries = own;
        let in_search = self.search.is_some() || self.flat || matches!(self.loc, Loc::Trash | Loc::Recent);
        // what the box searches the subfolders for does not also filter the results
        let filter = if self.sub_mode { crate::fayt::Matcher::All } else { crate::fayt::Matcher::new(&self.filter) };
        self.depth.clear();
        self.depth.resize(self.top_len, 0);
        if self.tree_on(cfg) && !self.tree.is_empty() {
            self.visible = self.tree_rows(cfg, &filter);
        } else {
            self.visible = (0..self.entries.len())
                .filter(|&i| {
                    let e = &self.entries[i];
                    (cfg.show_hidden || in_search || !e.hidden()) && filter.matches_entry(e) && self.only.as_ref().is_none_or(|f| f(&e.name, e.is_dir_like()))
                })
                .collect();
        }
        self.group_visible();
        self.branches = tree::branches_of(self.visible.iter().map(|&i| self.depth.get(i).copied().unwrap_or(0)));
        let names: HashSet<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
        self.selected.retain(|p| names.contains(p));
        if let Some(sel) = self.select_after.take() {
            let present: Vec<PathBuf> = sel.into_iter().filter(|p| names.contains(p)).collect();
            if present.is_empty() {
                // the new items may come with a later reload
            } else {
                self.selected = present.iter().cloned().collect();
                if let Some(i) = self.visible.iter().position(|&i| self.entries[i].path == present[0]) {
                    self.cursor = i;
                    self.scroll_to_cursor = true;
                }
                return;
            }
        }
        if let Some(c) = cur
            && let Some(i) = self.visible.iter().position(|&i| self.entries[i].path == c)
        {
            self.cursor = i;
            self.scroll_to_cursor = true;
            return;
        }
        self.cursor = self.cursor.min(self.visible.len().saturating_sub(1));
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.visible.get(self.cursor).and_then(|&i| self.entries.get(i))
    }

    pub fn entry_at(&self, vis: usize) -> Option<&Entry> {
        self.visible.get(vis).and_then(|&i| self.entries.get(i))
    }

    /// What an action applies to: the selection, or the item under the cursor.
    pub fn targets(&self) -> Vec<PathBuf> {
        if !self.selected.is_empty() {
            let mut v: Vec<PathBuf> = self.visible.iter().map(|&i| &self.entries[i].path).filter(|p| self.selected.contains(*p)).cloned().collect();
            if v.is_empty() {
                v = self.selected.iter().cloned().collect();
            }
            if !self.tree.is_empty() {
                // an item inside a folder that is picked too: the folder carries it already
                let picked: HashSet<PathBuf> = v.iter().cloned().collect();
                v.retain(|p| !p.ancestors().skip(1).any(|a| picked.contains(a)));
            }
            return v;
        }
        self.cursor_entry().map(|e| vec![e.path.clone()]).unwrap_or_default()
    }

    pub fn target_entries(&self) -> Vec<Entry> {
        let t: HashSet<PathBuf> = self.targets().into_iter().collect();
        self.visible.iter().map(|&i| &self.entries[i]).filter(|e| t.contains(&e.path)).cloned().collect()
    }

    /// How many selected items and the bytes of the selected files, cached until the
    /// selection or the listing changes.
    pub fn selection_summary(&self) -> (usize, u64) {
        // which items, not only how many: a click moving the selection keeps its size (a
        // fingerprint of the paths, skipped for huge selections, which change by count)
        let print = if self.selected.len() <= 4096 {
            self.selected.iter().fold(0u64, |h, p| h ^ xxhash_rust::xxh3::xxh3_64(p.as_os_str().as_encoded_bytes()))
        } else {
            0
        };
        let key = (self.selected.len(), self.generation, self.entries.len(), self.dir_sizes.len(), print);
        if let Some((k, v)) = self.sel_cache.get()
            && k == key
        {
            return v;
        }
        let mut n = 0;
        let mut bytes = 0;
        for e in &self.entries {
            if self.selected.contains(&e.path) {
                n += 1;
                if !e.is_dir_like() {
                    bytes += e.size;
                } else if let Some((b, _)) = self.dir_sizes.get(&e.path) {
                    bytes += b;
                }
            }
        }
        self.sel_cache.set(Some((key, (n, bytes))));
        (n, bytes)
    }

    pub fn select_all(&mut self) {
        self.selected = self.visible.iter().map(|&i| self.entries[i].path.clone()).collect();
    }

    pub fn invert_selection(&mut self) {
        let all: HashSet<PathBuf> = self.visible.iter().map(|&i| self.entries[i].path.clone()).collect();
        self.selected = all.difference(&self.selected).cloned().collect();
    }

    pub fn select_pattern(&mut self, pattern: &str, add: bool) {
        let pats: Vec<&str> = pattern.split(';').map(str::trim).filter(|s| !s.is_empty()).collect();
        for &i in &self.visible {
            let e = &self.entries[i];
            if pats.iter().any(|p| fsx::glob_match(p, &e.name)) {
                if add {
                    self.selected.insert(e.path.clone());
                } else {
                    self.selected.remove(&e.path);
                }
            }
        }
    }

    pub fn move_cursor(&mut self, to: isize, extend: bool) {
        if self.visible.is_empty() {
            return;
        }
        let to = to.clamp(0, self.visible.len() as isize - 1) as usize;
        if extend {
            let a = *self.anchor.get_or_insert(self.cursor);
            self.selected.clear();
            let (lo, hi) = (a.min(to), a.max(to));
            for v in lo..=hi {
                self.selected.insert(self.entries[self.visible[v]].path.clone());
            }
        } else {
            self.anchor = None;
        }
        self.cursor = to;
        self.scroll_to_cursor = true;
    }

    pub fn toggle_cursor(&mut self) {
        if let Some(e) = self.cursor_entry() {
            let p = e.path.clone();
            if !self.selected.remove(&p) {
                self.selected.insert(p);
            }
        }
    }

    pub fn set_search(&mut self, q: Option<String>, ctx: &egui::Context) {
        self.search = q.filter(|s| !s.trim().is_empty());
        self.adv = None;
        self.flat = false;
        self.filter.clear();
        self.filter_open = false;
        self.sub_mode = false;
        self.search_due = None;
        self.entries.clear();
        self.top_len = 0;
        self.visible.clear();
        self.selected.clear();
        self.cursor = 0;
        self.reload(ctx);
    }

    /// Can the filter box search the subfolders here (a folder, not the trash or recent files)?
    pub fn can_search(&self) -> bool {
        matches!(self.loc, Loc::Dir(_))
    }

    /// Lights or puts out the box's search of the subfolders. Lit, what is typed is searched
    /// for at once; put out, it filters the folder again.
    pub fn set_sub_mode(&mut self, on: bool, cfg: &Config, ctx: &egui::Context) {
        if on && !self.can_search() {
            return;
        }
        self.sub_mode = on;
        self.filter_open = true;
        self.filter_focus = true;
        self.adv = None;
        if on {
            self.run_sub_search(ctx);
        } else {
            self.search_due = None;
            if self.search.take().is_some() {
                self.reset_listing();
                self.reload(ctx);
            }
            self.refresh(cfg);
        }
    }

    /// Searches the subfolders for what is in the filter box, which stays as it is; an
    /// empty box shows the folder again.
    pub fn run_sub_search(&mut self, ctx: &egui::Context) {
        self.search_due = None;
        let q = Some(self.filter.trim().to_string()).filter(|q| !q.is_empty());
        if q == self.search && !self.flat && self.adv.is_none() {
            return;
        }
        self.search = q;
        self.adv = None;
        self.flat = false;
        self.reset_listing();
        self.reload(ctx);
    }

    /// Runs the advanced search here: its results stream in as the subfolder search's do,
    /// under `label`; Esc goes back to the folder.
    pub fn set_adv_search(&mut self, label: String, m: crate::search::Matcher, ctx: &egui::Context) {
        self.search = Some(label);
        self.adv = Some(Arc::new(m));
        self.flat = false;
        self.filter.clear();
        self.filter_open = false;
        self.sub_mode = false;
        self.search_due = None;
        self.reset_listing();
        self.reload(ctx);
    }

    fn reset_listing(&mut self) {
        self.entries.clear();
        self.top_len = 0;
        self.visible.clear();
        self.selected.clear();
        self.cursor = 0;
    }

    pub fn set_flat(&mut self, flat: bool, ctx: &egui::Context) {
        self.flat = flat;
        self.adv = None;
        // a list of files from many folders: never in columns
        if flat && self.view == ViewMode::Columns {
            self.view = ViewMode::List;
        }
        self.search = None;
        self.entries.clear();
        self.top_len = 0;
        self.visible.clear();
        self.selected.clear();
        self.cursor = 0;
        self.reload(ctx);
    }

    pub fn grid_columns(&self, width: f32, cfg: &Config) -> usize {
        ((width / (cfg.grid_size + 16.0)).floor() as usize).max(1)
    }

    /// Sorts like the list: folders first, hidden files last (when asked), then the key;
    /// the folders whose size was computed by their size.
    fn sort_entries(&self, v: &mut Vec<Entry>, cfg: &Config) {
        // the files used lately stay in the order they were used
        if self.loc == Loc::Recent {
            return;
        }
        if self.sort == SortKey::Size && !self.dir_sizes.is_empty() {
            for e in v.iter_mut().filter(|e| e.is_dir_like()) {
                if let Some((b, _)) = self.dir_sizes.get(&e.path) {
                    e.size = *b;
                }
            }
        }
        if matches!(self.sort, SortKey::Dimensions | SortKey::Duration) {
            for e in v.iter().filter(|e| !e.is_dir_like()) {
                crate::mediacols::request(&e.path, e.mtime);
            }
        }
        fsx::sort(v, self.sort, self.ascending, cfg.folders_first);
        if cfg.hidden_last {
            // stable: the order above stays inside each group
            v.sort_by_key(|e| (cfg.folders_first && !e.is_dir_like(), e.hidden()));
        }
    }

    /// List, grid or columns (Ctrl+1/2/3); the columns are a folder at a time, never a flat view.
    pub fn set_view(&mut self, view: ViewMode, cfg: &Config, ctx: &egui::Context) {
        if view == ViewMode::Columns && self.flat {
            self.set_flat(false, ctx);
        }
        if self.view == view {
            return;
        }
        let cur = self.cursor_entry().map(|e| e.path.clone());
        self.view = view;
        // the folders opened in place and the groups show in the list view only
        if !self.tree.is_empty() || self.group != GroupBy::None {
            self.restore_cursor = cur;
            self.refresh(cfg);
        }
        self.scroll_to_cursor = true;
    }

    /// Whether letters were typed to jump to a name in the last moment: `+` and `-` are
    /// part of the name then, not the pattern selection.
    pub fn typing_name(&self) -> bool {
        self.typeahead.1.elapsed() < Duration::from_millis(900)
    }

    /// Type to jump: the next name that starts with what was typed.
    pub fn type_ahead(&mut self, c: char) {
        if !self.typing_name() {
            self.typeahead.0.clear();
        }
        self.typeahead.0.extend(c.to_lowercase());
        self.typeahead.1 = Instant::now();
        let q = self.typeahead.0.clone();
        let n = self.visible.len();
        // a first letter moves on to the next name with it, the next letters refine the current one
        let start = if q.chars().count() == 1 { self.cursor + 1 } else { self.cursor };
        for k in 0..n {
            let v = (start + k) % n;
            if self.entries[self.visible[v]].name.to_lowercase().starts_with(&q) {
                self.move_cursor(v as isize, false);
                return;
            }
        }
    }
}

/// Every file under `root` (flat view), or the names that match `query` (search).
/// An item met by a walk: name, path, whether a folder, and the entry (remote) or the
/// metadata it is made from (local).
type WalkItem = (String, PathBuf, bool, Option<Entry>, Option<std::fs::Metadata>);

fn walk(root: &Path, query: Option<&str>, generation: u64, tx: &std::sync::mpsc::Sender<LoadMsg>, ctx: &egui::Context) {
    let started = Instant::now();
    let mut last_send = Instant::now();
    let mut batch = Vec::new();
    let mut total = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        // the items of the folder: local ones read lazily, remote ones listed by the server
        let local = !crate::vfs::is_remote(&dir) && !crate::arcfs::in_archive(&dir);
        let marks = local && crate::marks::kept_here(&dir);
        let items: Vec<WalkItem> = if !local {
            fsx::list(&dir).entries.into_iter().map(|e| (e.name.clone(), e.path.clone(), e.kind == fsx::Kind::Dir, Some(e), None)).collect()
        } else {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            rd.flatten()
                .filter_map(|item| {
                    let meta = item.metadata().ok()?;
                    Some((item.file_name().to_string_lossy().into_owned(), item.path(), meta.is_dir(), None, Some(meta)))
                })
                .collect()
        };
        for (name, path, is_dir, entry, meta) in items {
            if is_dir {
                // pseudo and huge system trees stay out of a search
                if !matches!(name.as_str(), ".git" | "node_modules" | ".cache" | "proc" | "sys") || query.is_some() && name != "proc" && name != "sys" {
                    stack.push(path.clone());
                }
            }
            let hit = match query {
                Some(q) => fsx::query_matches(q, &name),
                None => !is_dir,
            };
            if hit {
                let mut e = match (entry, meta) {
                    (Some(e), _) => e,
                    (None, Some(m)) => {
                        let mut e = Entry::from_meta(path, name, &m);
                        if marks {
                            e.marks = crate::marks::read(&e.path).ok().flatten().map(Box::new);
                        }
                        e
                    }
                    _ => continue,
                };
                let rel = dir.strip_prefix(root).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
                e.rel = Some(if rel.is_empty() { ".".into() } else { rel });
                batch.push(e);
                total += 1;
                if total >= SEARCH_LIMIT {
                    let _ = tx.send(LoadMsg::Batch {
                        generation,
                        entries: std::mem::take(&mut batch),
                        done: true,
                        error: Some(trf("Stopped at {} results", &[&SEARCH_LIMIT])),
                    });
                    return;
                }
            }
            if last_send.elapsed() > Duration::from_millis(250) && !batch.is_empty() {
                if tx.send(LoadMsg::Batch { generation, entries: std::mem::take(&mut batch), done: false, error: None }).is_err() {
                    return;
                }
                ctx.request_repaint();
                last_send = Instant::now();
            }
        }
        if started.elapsed() > Duration::from_secs(120) {
            let _ =
                tx.send(LoadMsg::Batch { generation, entries: std::mem::take(&mut batch), done: true, error: Some(tr("Stopped after two minutes").into()) });
            return;
        }
    }
    let _ = tx.send(LoadMsg::Batch { generation, entries: batch, done: true, error: None });
}

/// The advanced search's walk (search.rs), sent in batches as `walk` sends its results.
fn walk_adv(root: &Path, m: &crate::search::Matcher, cancel: &AtomicBool, seen: &AtomicUsize, generation: u64, tx: &Sender<LoadMsg>, ctx: &egui::Context) {
    let mut last_send = Instant::now();
    let mut batch = Vec::new();
    let mut total = 0usize;
    let mut error = None;
    crate::search::walk(root, m, cancel, seen, |mut e, dir| {
        let rel = dir.strip_prefix(root).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
        e.rel = Some(if rel.is_empty() { ".".into() } else { rel });
        batch.push(e);
        total += 1;
        if total >= SEARCH_LIMIT {
            error = Some(trf("Stopped at {} results", &[&SEARCH_LIMIT]));
            return false;
        }
        if last_send.elapsed() > Duration::from_millis(250) {
            if tx.send(LoadMsg::Batch { generation, entries: std::mem::take(&mut batch), done: false, error: None }).is_err() {
                return false;
            }
            ctx.request_repaint();
            last_send = Instant::now();
        }
        true
    });
    let _ = tx.send(LoadMsg::Batch { generation, entries: batch, done: true, error });
}

// ---- drawing ----

pub struct DrawCtx<'a> {
    pub cfg: &'a Config,
    pub pal: &'a Palette,
    pub thumbs: &'a mut Thumbs,
    pub focused: bool,
    pub cut: &'a HashSet<PathBuf>,
}

fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

impl Pane {
    /// The list or the grid; returns what the app has to act on.
    pub fn draw_body(&mut self, ui: &mut egui::Ui, dc: &mut DrawCtx) -> Vec<Event> {
        let mut events = Vec::new();
        let full = ui.available_rect_before_wrap();
        // the whole body: a drop target, a click on empty space, the context menu of the folder
        let bg = ui.interact(full, ui.scope_id().with("pane-bg"), Sense::click_and_drag());
        if bg.clicked() || bg.secondary_clicked() || bg.drag_started() {
            events.push(Event::Focus);
        }
        // rubber band selection: where it is now is known before the items are drawn, so those
        // it covers show as selected while it is dragged (`band`)
        if bg.drag_started() {
            self.rubber = bg.interact_pointer_pos();
            if !ui.input(|i| i.modifiers.ctrl || i.modifiers.shift) {
                self.selected.clear();
            }
            self.rubber_base = self.selected.clone();
        }
        if let (Some(start), Some(now)) = (self.rubber, ui.input(|i| i.pointer.interact_pos()))
            && bg.dragged()
        {
            self.rubber_rect = Some(Rect::from_two_pos(start, now));
        }
        // the selection is the one before the band plus what it covers
        if self.rubber_rect.is_some() {
            self.selected = self.rubber_base.clone();
        }
        // search results and flat views come from many folders: a list then
        let columns = self.view == ViewMode::Columns && self.search.is_none() && !self.flat && matches!(self.loc, Loc::Dir(_));
        // in columns the message stays in the column of this folder
        if !columns {
            self.empty_state(ui, full, dc);
        }
        match self.view {
            ViewMode::Columns if columns => self.draw_columns(ui, dc, &mut events),
            ViewMode::List | ViewMode::Columns => self.draw_list(ui, dc, &mut events),
            ViewMode::Grid => self.draw_grid(ui, dc, &mut events),
        }
        // empty space below the items
        let clicked_empty = bg.clicked() && !events.iter().any(|e| matches!(e, Event::Open(_) | Event::Context(_)));
        if clicked_empty && !ui.input(|i| i.modifiers.ctrl || i.modifiers.shift) {
            self.selected.clear();
        }
        if bg.secondary_clicked() {
            self.selected.clear();
            events.push(Event::Context(None));
        }
        if let Some(r) = self.rubber_rect
            && bg.dragged()
        {
            ui.painter().rect(r, CornerRadius::same(2), dc.pal.accent.gamma_multiply(0.12), Stroke::new(1.0, dc.pal.accent), StrokeKind::Inside);
        }
        if bg.drag_stopped() {
            self.rubber = None;
            self.rubber_rect = None;
        }
        if let Some(dir) = self.dir() {
            crate::dnd::over(&bg, dir);
        }
        if let Some(dir) = self.dir()
            && let Some(p) = bg.dnd_release_payload::<DragPayload>()
        {
            events.push(Event::Drop { target: dir.to_path_buf(), paths: p.paths.clone() });
        }
        // a folder held over long enough opens here, once its rows are drawn; the drag goes
        // on over the new listing, its payload kept by egui until the button is released
        if let Some(p) = self.spring_to.take() {
            events.push(Event::Focus);
            self.go(Loc::Dir(p), ui.ctx());
        }
        events
    }

    /// The drop highlight of a folder row or tile a drag is held over (`hover`): whether it
    /// shows now, off in the blinks before the folder springs open (spring.rs); when it
    /// opens, it does after the frame. Not in the trash, whose folders take nothing.
    pub(crate) fn spring_lit(&mut self, ctx: &egui::Context, resp: &egui::Response, path: &Path, hover: bool) -> bool {
        if !hover || !matches!(self.loc, Loc::Dir(_)) {
            return hover;
        }
        let Some(p) = resp.dnd_hover_payload::<DragPayload>() else { return hover };
        if !crate::spring::can_open(&p.paths, path, self.dir()) {
            return hover;
        }
        let (lit, open) = crate::spring::hold(ctx, resp.id.with(path));
        if open {
            self.spring_to = Some(path.to_path_buf());
        }
        lit
    }

    /// Loading, an error, an empty folder or nothing matching, in the middle of `rect`.
    fn empty_state(&self, ui: &egui::Ui, rect: Rect, dc: &DrawCtx) {
        if self.loading && self.visible.is_empty() {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, tr("Loading…"), FontId::proportional(14.0), dc.pal.subtle);
        } else if let Some(err) = &self.error {
            if self.visible.is_empty() {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, err, FontId::proportional(14.0), dc.pal.crit);
            }
        } else if self.visible.is_empty() {
            let msg = if !self.filter.is_empty() {
                tr("Nothing matches the filter")
            } else if self.search.is_some() {
                tr("No results")
            } else {
                tr("Empty folder")
            };
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(14.0), dc.pal.subtle);
        }
    }

    pub(crate) fn row_interact(&mut self, ui: &mut egui::Ui, resp: &egui::Response, vis: usize, events: &mut Vec<Event>, dc: &DrawCtx) {
        let Some(e) = self.entry_at(vis) else { return };
        let path = e.path.clone();
        let dir_like = e.is_dir_like();
        let mods = ui.input(|i| i.modifiers);
        if resp.clicked() {
            events.push(Event::Focus);
            if mods.ctrl {
                if !self.selected.remove(&path) {
                    self.selected.insert(path.clone());
                }
                self.cursor = vis;
                self.anchor = Some(vis);
            } else if mods.shift {
                self.move_cursor(vis as isize, true);
            } else {
                self.selected.clear();
                self.selected.insert(path.clone());
                self.cursor = vis;
                self.anchor = Some(vis);
                if dc.cfg.single_click {
                    events.push(Event::Open(path.clone()));
                }
            }
        }
        if resp.double_clicked() && !dc.cfg.single_click {
            events.push(Event::Open(path.clone()));
        }
        if resp.middle_clicked() {
            events.push(Event::Preview(path.clone()));
        }
        if resp.secondary_clicked() {
            events.push(Event::Focus);
            if !self.selected.contains(&path) {
                self.selected.clear();
                self.selected.insert(path.clone());
            }
            self.cursor = vis;
            events.push(Event::Context(Some(path.clone())));
        }
        if resp.drag_started() && self.loc != Loc::Trash {
            if !self.selected.contains(&path) {
                self.selected.clear();
                self.selected.insert(path.clone());
                self.cursor = vis;
            }
            resp.dnd_set_drag_payload(DragPayload { paths: self.targets() });
        }
        if dir_like {
            crate::dnd::over(resp, &path);
        }
        if dir_like
            && let Some(p) = resp.dnd_release_payload::<DragPayload>()
            && !p.paths.contains(&path)
        {
            events.push(Event::Drop { target: path.clone(), paths: p.paths.clone() });
        }
    }

    /// Selects the item at `rect` when the rubber band covers it: before it is painted.
    pub(crate) fn band(&mut self, rect: Rect, vis: usize) {
        if self.rubber_rect.is_some_and(|r| r.intersects(rect))
            && let Some(p) = self.entry_at(vis).map(|e| e.path.clone())
        {
            self.selected.insert(p);
        }
    }

    /// The columns shown in a pane `width` wide, with their widths.
    fn columns(&self, ui: &egui::Ui, cfg: &Config, width: f32) -> Vec<(Col, f32)> {
        let mut v = self.all_columns(cfg);
        // never narrower than its title, and the arrow of the sort next to it
        let title = |c: Col| {
            let (label, key, _) = c.head();
            let t = crate::widgets::caps(ui, tr(label), 11.0, 0.05, Color32::WHITE, false).size().x;
            (t + if key.is_some() { 14.0 } else { 0.0 }).ceil()
        };
        for (c, w) in &mut v {
            *w = w.max(title(*c));
        }
        // a narrow pane keeps the name readable: the columns that can say less get narrower
        // first (the owner without its group, the kind cut short), then they go, the least
        // useful first (the icon already tells the kind, as in Folio)
        let roomy = |v: &[(Col, f32)]| width - cols_need(v) >= (width * 0.4).max(150.0);
        if !roomy(&v) {
            for (c, w) in &mut v {
                *w = w.min(c.compact().max(title(*c)));
            }
        }
        for drop in [Col::Accessed, Col::Created, Col::Git, Col::Duration, Col::Dims, Col::Kind, Col::Perms, Col::Owner, Col::Modified, Col::Size] {
            if roomy(&v) {
                break;
            }
            v.retain(|(c, _)| *c != drop);
        }
        fit_widths(&mut v, &cfg.col_widths, width);
        v
    }

    fn all_columns(&self, cfg: &Config) -> Vec<(Col, f32)> {
        let mut v = Vec::new();
        // a server tells no owner, and SMB no permissions
        let remote = self.dir().map(crate::vfs::split);
        let (remote, smb) = match remote {
            Some(Some((id, _))) => (true, crate::vfs::connection(&id).is_some_and(|c| c.kind == crate::conns::Kind::Smb)),
            _ => (false, false),
        };
        // git and the media are read only here, not on a server
        if cfg.col_git && !remote {
            v.push((Col::Git, 30.0));
        }
        if cfg.col_perms && !smb {
            v.push((Col::Perms, 92.0));
        }
        if cfg.col_owner && !remote {
            v.push((Col::Owner, 130.0));
        }
        if cfg.col_size {
            v.push((Col::Size, 66.0));
        }
        if cfg.col_dims && !remote {
            v.push((Col::Dims, 84.0));
        }
        if cfg.col_duration && !remote {
            v.push((Col::Duration, 60.0));
        }
        if cfg.col_kind {
            v.push((Col::Kind, 130.0));
        }
        let date_w = if cfg.full_dates { 150.0 } else { 116.0 };
        if cfg.col_modified {
            let trash = self.loc == Loc::Trash;
            v.push((Col::Modified, if trash { 150.0 } else { date_w }));
        }
        if cfg.col_created && !remote {
            v.push((Col::Created, date_w));
        }
        if cfg.col_accessed && !remote {
            v.push((Col::Accessed, date_w));
        }
        v
    }

    fn draw_header(&mut self, ui: &mut egui::Ui, dc: &DrawCtx, cols: &[(Col, f32)], events: &mut Vec<Event>) -> bool {
        // rynas's `.list-head`: 28 px, labels in small capitals (11 px, spaced .05 em), faint
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
        let p = ui.painter();
        p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, dc.pal.border));
        // the titles stand over the rows
        let rect = rect.shrink2(Vec2::new(gutter(rect.width()), 0.0));
        let mut changed = false;
        let mut x = rect.right() - 8.0;
        let mut cells: Vec<(Rect, &str, Option<SortKey>, Align2)> = Vec::new();
        let mut edges = Vec::new();
        for (c, w) in cols.iter().rev() {
            let r = Rect::from_min_max(Pos2::new(x - w, rect.top()), Pos2::new(x, rect.bottom()));
            let (label, key, align) = c.head();
            cells.push((r, label, key, align));
            edges.push((*c, r));
            x -= w + 10.0;
        }
        let name_r = Rect::from_min_max(Pos2::new(rect.left() + 8.0, rect.top()), Pos2::new(x, rect.bottom()));
        cells.push((name_r, "Name", Some(SortKey::Name), Align2::LEFT_CENTER));
        for (r, label, key, align) in cells {
            let resp = ui.interact(r, ui.scope_id().with(("hdr", label)), Sense::click());
            column_menu(&resp, dc, self.group, events);
            let active = key == Some(self.sort);
            let color = if resp.hovered() && key.is_some() { dc.pal.text } else { dc.pal.subtle };
            // the English label is the id of the header cell: translated only here
            let g = crate::widgets::caps(ui, tr(label), 11.0, 0.05, color, false);
            let gw = g.size().x;
            let x0 = if align == Align2::RIGHT_CENTER { r.right() - gw } else { r.left() };
            ui.painter().with_clip_rect(r.intersect(ui.clip_rect())).galley(Pos2::new(x0.max(r.left()), r.center().y - g.size().y / 2.0), g, color);
            if active {
                // rynas's ▲ / ▼ in the accent colour, 4 px from the label
                let arrow = if self.ascending { "▲" } else { "▼" };
                let (ax, al) = if align == Align2::RIGHT_CENTER { (x0 - 4.0, Align2::RIGHT_CENTER) } else { (x0 + gw + 4.0, Align2::LEFT_CENTER) };
                ui.painter().text(Pos2::new(ax, r.center().y), al, arrow, FontId::proportional(9.0), dc.pal.accent);
            }
            if resp.clicked()
                && let Some(k) = key
            {
                if self.sort == k {
                    self.ascending = !self.ascending;
                } else {
                    self.sort = k;
                    self.ascending = k == SortKey::Name || k == SortKey::Kind;
                }
                changed = true;
            }
        }
        // the left edge of each column, in the gap before it: dragged it follows the pointer
        // and the name takes or gives the room; a double click gives the width back
        let name_w = x - rect.left();
        let over = ui.rect_contains_pointer(rect);
        for (c, r) in edges {
            let ex = r.left() - 5.0;
            let grip = Rect::from_min_max(Pos2::new(ex - 5.0, r.top()), Pos2::new(ex + 5.0, r.bottom()));
            let resp = ui.interact(grip, ui.scope_id().with(("hdr-edge", c.key())), Sense::click_and_drag());
            column_menu(&resp, dc, self.group, events);
            let lit = resp.hovered() || resp.dragged();
            if lit {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if lit || over {
                let stroke = if lit { Stroke::new(2.0, dc.pal.accent) } else { Stroke::new(1.0, dc.pal.border_strong) };
                ui.painter().vline(ex, (r.top() + 6.0)..=(r.bottom() - 6.0), stroke);
            }
            if resp.double_clicked() {
                events.push(Event::ColReset(c.key()));
            } else if resp.dragged()
                && let Some(p) = resp.interact_pointer_pos()
            {
                let most = (r.width() + name_w - NAME_MIN).max(c.min_width());
                let w = (r.right() - p.x - 5.0).clamp(c.min_width(), most);
                // the other widths as they are shown, so that nothing else moves
                let shown = cols.iter().filter(|(o, _)| *o != c && dc.cfg.col_widths.contains_key(o.key())).map(|(o, w)| (o.key(), *w));
                events.push(Event::ColWidths(shown.chain([(c.key(), w)]).collect()));
            }
            if resp.drag_stopped() {
                events.push(Event::ColDone);
            }
        }
        changed
    }

    fn draw_list(&mut self, ui: &mut egui::Ui, dc: &mut DrawCtx, events: &mut Vec<Event>) {
        let side = gutter(ui.available_width());
        let cols = self.columns(ui, dc.cfg, ui.available_width() - 2.0 * side);
        if self.draw_header(ui, dc, &cols, events) {
            self.refresh(dc.cfg);
        }
        // a grouped list has the titles of its groups among the items
        let grouped = self.rows_ok();
        let n = if grouped { self.rows.len() } else { self.visible.len() };
        let row_h = row_h(dc.cfg);
        let tree_on = self.tree_on(dc.cfg);
        let mut toggle = None;
        let mut fold = None;
        let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("list");
        if self.scroll_to_cursor {
            let spacing = ui.spacing().item_spacing.y;
            let row = if grouped { self.vis_row.get(self.cursor).copied().unwrap_or(0) } else { self.cursor };
            let target = row as f32 * (row_h + spacing);
            let view_h = ui.available_height() - 4.0;
            let cur = ui.ctx().memory(|m| m.data.get_temp::<f32>(ui.scope_id().with("list-off"))).unwrap_or(0.0);
            let off = if target < cur {
                target
            } else if target + row_h > cur + view_h {
                target + row_h - view_h + 2.0
            } else {
                cur
            };
            sa = sa.vertical_scroll_offset(off.max(0.0));
            self.scroll_to_cursor = false;
        }
        let out = sa.show_rows(ui, row_h, n, |ui, range| {
            let width = ui.available_width();
            for row in range {
                let (id, rect) = ui.allocate_space(Vec2::new(width, row_h));
                let rect = rect.shrink2(Vec2::new(side, 0.0));
                let vis = match self.rows.get(row).filter(|_| grouped) {
                    Some(groups::Row::Head { label, count, folded }) => {
                        let resp = ui.interact(rect, id, Sense::click());
                        paint_head(ui, rect, &resp, label, *count, *folded, dc);
                        if resp.clicked() {
                            fold = Some(label.clone());
                        }
                        continue;
                    }
                    Some(groups::Row::Item(v)) => *v,
                    None => row,
                };
                let resp = ui.interact(rect, id, Sense::click_and_drag());
                self.band(rect, vis);
                self.paint_row(ui, rect, &resp, vis, dc, &cols);
                self.row_interact(ui, &resp, vis, events, dc);
                // the arrow that opens the folder in place, above the row
                if tree_on && let Some(p) = self.twisty(ui, rect, vis, dc) {
                    toggle = Some(p);
                }
            }
        });
        ui.ctx().memory_mut(|m| m.data.insert_temp(ui.scope_id().with("list-off"), out.state.clamped_offset().y));
        if let Some(p) = toggle {
            events.push(Event::Focus);
            self.toggle_open(&p, None, dc.cfg, ui.ctx());
        }
        if let Some(label) = fold {
            events.push(Event::Focus);
            self.toggle_group(&label, dc.cfg);
        }
    }

    fn paint_row(&mut self, ui: &mut egui::Ui, rect: Rect, resp: &egui::Response, vis: usize, dc: &mut DrawCtx, cols: &[(Col, f32)]) {
        let Some(&idx) = self.visible.get(vis) else { return };
        let pal = dc.pal;
        let cfg = dc.cfg;
        let drop_hover = {
            let e = &self.entries[idx];
            let hover = e.is_dir_like() && resp.dnd_hover_payload::<DragPayload>().is_some_and(|p| !p.paths.contains(&e.path));
            let path = e.path.clone();
            self.spring_lit(ui.ctx(), resp, &path, hover)
        };
        let e = &self.entries[idx];
        let selected = self.selected.contains(&e.path);
        let painter = ui.painter_at(rect);
        let bg = if drop_hover {
            pal.accent.gamma_multiply(0.35)
        } else if selected {
            pal.sel
        } else if resp.hovered() {
            pal.surface_hover
        } else if vis % 2 == 1 {
            pal.striped
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect.shrink2(Vec2::new(2.0, 0.0)), CornerRadius::same(4), bg);
        if vis == self.cursor && dc.focused {
            painter.rect_stroke(rect.shrink2(Vec2::new(2.5, 0.5)), CornerRadius::same(4), Stroke::new(1.0, pal.accent.gamma_multiply(0.8)), StrokeKind::Inside);
        }
        let cut = dc.cut.contains(&e.path);
        let tint = crate::views::tint(e, cfg);
        let mut color = if cfg.colors { pal.tint(tint) } else { pal.text };
        if cut {
            color = color.gamma_multiply(0.45);
        }
        let (name_px, col_px) = text_px(cfg);
        let mut x = rect.left() + 10.0;
        if self.tree_on(cfg) {
            // indented by level, never more than 6: deep trees ellipsize their names instead
            x += self.depth_of(vis).min(tree::MAX_INDENT) as f32 * 16.0 + 16.0;
        }
        let cy = rect.center().y;
        if cfg.icons {
            let ic = icons::icon_color(e, color, pal);
            let ic = if cut && ic != color { ic.gamma_multiply(0.45) } else { ic };
            painter.text(Pos2::new(x + 8.0, cy), Align2::CENTER_CENTER, icons::glyph(e), icon_font(name_px + 1.0), ic);
            x += 24.0;
        }
        // the columns, from the right
        let mut right = rect.right() - 8.0;
        let mut col_rects = Vec::new();
        for (c, w) in cols.iter().rev() {
            col_rects.push((*c, Rect::from_min_max(Pos2::new(right - w, rect.top()), Pos2::new(right, rect.bottom()))));
            right -= w + 10.0;
        }
        // the dots of the colour labels follow the name
        let dots = crate::marks::dots_width(e);
        let name_max = right - x - if dots > 0.0 { dots + 8.0 } else { 0.0 };
        let renaming = self.rename.as_ref().is_some_and(|r| r.path == e.path);
        if !renaming {
            // the name and what follows it never run into the columns
            let painter = painter.with_clip_rect(Rect::from_min_max(rect.min, Pos2::new(right - 6.0, rect.max.y)).intersect(painter.clip_rect()));
            let mut name = e.name.clone();
            // eza's bold classes in a real bold face
            let font = if tint.bold() && cfg.colors { FontId::new(name_px, egui::FontFamily::Name("bold".into())) } else { FontId::proportional(name_px) };
            let mut galley = painter.layout_no_wrap(name.clone(), font.clone(), color);
            if galley.size().x > name_max && name_max > 30.0 {
                // ellipsis in the middle keeps the extension visible
                let chars: Vec<char> = name.chars().collect();
                let mut keep = chars.len();
                while keep > 4 && galley.size().x > name_max {
                    keep -= 2;
                    let head: String = chars[..keep / 2].iter().collect();
                    let tail: String = chars[chars.len() - keep / 2..].iter().collect();
                    name = format!("{head}…{tail}");
                    galley = painter.layout_no_wrap(name.clone(), font.clone(), color);
                }
            }
            let gw = galley.size().x;
            painter.galley(Pos2::new(x, cy - galley.size().y / 2.0), galley, color);
            let mut tail_x = x + gw + 8.0;
            if dots > 0.0 {
                crate::marks::paint_dots(&painter, Pos2::new(tail_x - 2.0, cy), e, pal);
                tail_x += dots + 6.0;
            }
            if let Some(t) = &e.link_target
                && tail_x < right - 40.0
            {
                let txt = format!("→ {t}");
                painter.text(
                    Pos2::new(tail_x, cy),
                    Align2::LEFT_CENTER,
                    txt,
                    FontId::proportional(12.0),
                    if e.broken { pal.t_red } else { pal.t_cyan.gamma_multiply(0.8) },
                );
                tail_x = right;
            }
            if let Some(rel) = &e.rel
                && tail_x < right - 40.0
            {
                painter.text(Pos2::new(tail_x, cy), Align2::LEFT_CENTER, rel, FontId::proportional(12.0), pal.subtle);
            }
        }
        let small = mono(col_px);
        for (c, r) in col_rects {
            // a column made narrow does not run into the next one
            let painter = painter.with_clip_rect(r.expand2(Vec2::new(4.0, 0.0)).intersect(painter.clip_rect()));
            match c {
                Col::Perms => {
                    let s = fsx::mode_string(e.kind, e.mode);
                    let mut px = r.left();
                    for (i, ch) in s.chars().enumerate() {
                        let col = if cfg.colors { pal.perm_color(i, ch) } else { pal.muted };
                        let g = painter.layout_no_wrap(ch.to_string(), small.clone(), col);
                        let w = g.size().x;
                        painter.galley(Pos2::new(px, r.center().y - g.size().y / 2.0), g, col);
                        px += w;
                    }
                }
                Col::Owner => {
                    // user:group, the group dimmer; in a narrow column the user alone, then cut
                    // short with "…" (Dolphin)
                    let col = if e.uid == fsx::my_uid() { pal.t_yellow } else { pal.muted };
                    let user = painter.layout_no_wrap(fsx::user_name(e.uid), small.clone(), col);
                    let group = painter.layout_no_wrap(format!(":{}", fsx::group_name(e.gid)), small.clone(), pal.subtle);
                    let y = r.center().y - user.size().y / 2.0;
                    if user.size().x + group.size().x <= r.width() {
                        let gx = r.left() + user.size().x;
                        painter.galley(Pos2::new(r.left(), y), user, col);
                        painter.galley(Pos2::new(gx, y), group, pal.subtle);
                    } else {
                        let g = elided(&painter, fsx::user_name(e.uid), small.clone(), col, r.width());
                        painter.galley(Pos2::new(r.left(), y), g, col);
                    }
                }
                Col::Size => {
                    if let Some((b, partial)) = self.dir_sizes.get(&e.path).filter(|_| e.is_dir_like()) {
                        // a folder's computed size; "+" when some of it could not be read
                        let (s, unit) = fsx::size_parts(*b, cfg.binary_sizes);
                        let col = if cfg.colors { pal.size_color(unit) } else { pal.muted };
                        painter.text(r.right_center(), Align2::RIGHT_CENTER, if *partial { format!("{s}+") } else { s }, small.clone(), col);
                    } else if e.is_dir_like() {
                        painter.text(r.right_center(), Align2::RIGHT_CENTER, "-", small.clone(), pal.t_gray);
                    } else {
                        let (s, unit) = fsx::size_parts(e.size, cfg.binary_sizes);
                        let col = if cfg.colors { pal.size_color(unit) } else { pal.muted };
                        painter.text(r.right_center(), Align2::RIGHT_CENTER, s, small.clone(), col);
                    }
                }
                Col::Kind => {
                    let g = elided(&painter, icons::kind_label(e).to_string(), FontId::proportional(col_px - 0.5), pal.subtle, r.width());
                    painter.galley(Pos2::new(r.left(), r.center().y - g.size().y / 2.0), g, pal.subtle);
                }
                Col::Modified | Col::Created | Col::Accessed => {
                    let t = match c {
                        Col::Created => e.btime,
                        Col::Accessed => e.atime,
                        _ => e.mtime,
                    };
                    let text = match &e.trash {
                        Some(ti) if c == Col::Modified => ti.deleted.get(..16).unwrap_or(&ti.deleted).to_string(),
                        _ if cfg.relative_dates => crate::views::relative_date(t, cfg.full_dates),
                        _ => fsx::eza_date(t, cfg.full_dates),
                    };
                    if cfg.today_highlight && e.trash.is_none() && crate::views::is_today(t) {
                        // today's dates in the accent colour and bold (rynas's "Highlight today's dates")
                        painter.text(r.left_center(), Align2::LEFT_CENTER, text, FontId::new(col_px, FontFamily::Name("bold".into())), pal.accent);
                    } else {
                        painter.text(r.left_center(), Align2::LEFT_CENTER, text, small.clone(), if cfg.colors { pal.t_blue } else { pal.muted });
                    }
                }
                Col::Dims | Col::Duration => {
                    // read on a worker (mediacols.rs): nothing until it comes
                    if !e.is_dir_like()
                        && let Some(m) = crate::mediacols::get(&e.path, e.mtime, ui.ctx())
                    {
                        let text = match c {
                            Col::Dims => m.dims.map(|(w, h)| format!("{w}×{h}")),
                            _ => m.secs.map(crate::media::clock),
                        };
                        if let Some(text) = text {
                            painter.text(r.right_center(), Align2::RIGHT_CENTER, text, small.clone(), if cfg.colors { pal.t_purple } else { pal.muted });
                        }
                    }
                }
                Col::Git => {
                    if let Some(st) = self.git.as_ref().and_then(|(_, g)| g.of(&e.path)) {
                        use crate::git::State;
                        let col = match st {
                            State::Modified => pal.t_yellow,
                            State::Added => pal.t_green,
                            State::Untracked => pal.t_cyan,
                            State::Renamed => pal.t_blue,
                            State::Conflict => pal.t_red,
                            State::Ignored => pal.subtle,
                        };
                        let col = if cfg.colors || st == State::Ignored { col } else { pal.muted };
                        painter.text(
                            r.left_center() + Vec2::new(4.0, 0.0),
                            Align2::LEFT_CENTER,
                            st.letter(),
                            FontId::new(col_px, FontFamily::Name("bold".into())),
                            col,
                        );
                    }
                }
            }
        }
        if renaming {
            let r = Rect::from_min_max(Pos2::new(x - 2.0, rect.top() + 1.0), Pos2::new(right, rect.bottom() - 1.0));
            self.rename_box(ui, r);
        }
    }

    pub(crate) fn rename_box(&mut self, ui: &mut egui::Ui, r: Rect) {
        let Some(edit) = &mut self.rename else { return };
        let id = egui::Id::unique(("rename", &edit.path));
        let px = if r.height() >= 28.0 {
            16.0
        } else if r.height() <= 21.0 {
            13.0
        } else {
            14.0
        };
        let resp = ui.put(r, egui::TextEdit::singleline(&mut edit.text).id(id).font(FontId::proportional(px)).margin(Vec2::new(4.0, 2.0)));
        if edit.fresh {
            edit.fresh = false;
            resp.request_focus();
            // the name without its extension is selected, as every file manager does
            let stem = fsx::split_ext(&edit.text).0.chars().count();
            let is_dir = edit.path.is_dir();
            let end = if is_dir { edit.text.chars().count() } else { stem };
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
                state.store(ui.ctx(), id);
            }
        }
        if resp.lost_focus() {
            self.rename_commit = Some(!ui.input(|i| i.key_pressed(egui::Key::Escape)));
        }
    }

    fn draw_grid(&mut self, ui: &mut egui::Ui, dc: &mut DrawCtx, events: &mut Vec<Event>) {
        let width = ui.available_width();
        let cols = self.grid_columns(width, dc.cfg);
        let tile_w = width / cols as f32;
        let tile_h = dc.cfg.grid_size + 52.0;
        let n = self.visible.len();
        let rows = n.div_ceil(cols);
        let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("grid");
        if self.scroll_to_cursor {
            let spacing = ui.spacing().item_spacing.y;
            let row = self.cursor / cols;
            let target = row as f32 * (tile_h + spacing);
            let view_h = ui.available_height();
            let cur = ui.ctx().memory(|m| m.data.get_temp::<f32>(ui.scope_id().with("grid-off"))).unwrap_or(0.0);
            let off = if target < cur {
                target
            } else if target + tile_h > cur + view_h {
                target + tile_h - view_h + 2.0
            } else {
                cur
            };
            sa = sa.vertical_scroll_offset(off.max(0.0));
            self.scroll_to_cursor = false;
        }
        let out = sa.show_rows(ui, tile_h, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for c in 0..cols {
                        let vis = row * cols + c;
                        if vis >= n {
                            break;
                        }
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(tile_w, tile_h), Sense::click_and_drag());
                        self.band(rect, vis);
                        self.paint_tile(ui, rect, &resp, vis, dc);
                        self.row_interact(ui, &resp, vis, events, dc);
                    }
                });
            }
        });
        ui.ctx().memory_mut(|m| m.data.insert_temp(ui.scope_id().with("grid-off"), out.state.clamped_offset().y));
    }

    fn paint_tile(&mut self, ui: &mut egui::Ui, rect: Rect, resp: &egui::Response, vis: usize, dc: &mut DrawCtx) {
        let Some(&idx) = self.visible.get(vis) else { return };
        let pal = dc.pal;
        let e = self.entries[idx].clone();
        let selected = self.selected.contains(&e.path);
        let painter = ui.painter_at(rect);
        let inner = rect.shrink(4.0);
        let hover = e.is_dir_like() && resp.dnd_hover_payload::<DragPayload>().is_some_and(|p| !p.paths.contains(&e.path));
        let drop_hover = self.spring_lit(ui.ctx(), resp, &e.path, hover);
        let bg = if drop_hover {
            pal.accent.gamma_multiply(0.35)
        } else if selected {
            pal.sel
        } else if resp.hovered() {
            pal.surface_hover
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(inner, CornerRadius::same(8), bg);
        if vis == self.cursor && dc.focused {
            painter.rect_stroke(inner, CornerRadius::same(8), Stroke::new(1.0, pal.accent), StrokeKind::Inside);
        }
        let size = dc.cfg.grid_size;
        let img_rect = Rect::from_center_size(Pos2::new(inner.center().x, inner.top() + 6.0 + size / 2.0), Vec2::splat(size));
        let tint = crate::views::tint(&e, dc.cfg);
        let mut color = if dc.cfg.colors { pal.tint(tint) } else { pal.text };
        if dc.cut.contains(&e.path) {
            color = color.gamma_multiply(0.45);
        }
        let mut drawn = false;
        if dc.cfg.thumbnails
            && e.kind != fsx::Kind::Dir
            && crate::thumbs::can_thumb(&e.name)
            && let Some(tex) = dc.thumbs.get(&e.path, e.mtime)
        {
            let ts = tex.resolution_vec2();
            let scale = (size / ts.x).min(size / ts.y);
            let r = Rect::from_center_size(img_rect.center(), ts * scale);
            painter.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            drawn = true;
        }
        if !drawn {
            let cut = dc.cut.contains(&e.path);
            let ic = icons::icon_color(&e, color, pal);
            let ic = if cut && ic != color { ic.gamma_multiply(0.45) } else { ic };
            painter.text(img_rect.center(), Align2::CENTER_CENTER, icons::glyph(&e), icon_font(size * 0.55), ic);
        }
        // the colour labels in the tile's corner
        crate::marks::paint_dots(&painter, inner.left_top() + Vec2::new(7.0, 9.0), &e, pal);
        let renaming = self.rename.as_ref().is_some_and(|r| r.path == e.path);
        let label_rect = Rect::from_min_max(Pos2::new(inner.left() + 4.0, img_rect.bottom() + 4.0), Pos2::new(inner.right() - 4.0, inner.bottom()));
        if renaming {
            self.rename_box(ui, Rect::from_min_size(label_rect.min, Vec2::new(label_rect.width(), 22.0)));
        } else {
            let mut job = egui::text::LayoutJob::simple(e.name.clone(), FontId::proportional(12.5), color, label_rect.width());
            job.wrap.max_rows = 2;
            job.wrap.break_anywhere = true;
            job.halign = egui::Align::Center;
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            painter.galley(Pos2::new(label_rect.center().x, label_rect.top()), galley, color);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Col {
    Git,
    Perms,
    Owner,
    Size,
    Dims,
    Duration,
    Kind,
    Modified,
    Created,
    Accessed,
}

impl Col {
    /// Its name in the settings' `col_widths`.
    fn key(self) -> &'static str {
        match self {
            Col::Perms => "perms",
            Col::Owner => "owner",
            Col::Size => "size",
            Col::Kind => "kind",
            Col::Modified => "modified",
            Col::Created => "created",
            Col::Accessed => "accessed",
            Col::Dims => "dims",
            Col::Duration => "duration",
            Col::Git => "git",
        }
    }

    /// Its title (in English: the id of the header cell), what it sorts by, its side.
    fn head(self) -> (&'static str, Option<SortKey>, Align2) {
        match self {
            Col::Perms => ("Permissions", None, Align2::LEFT_CENTER),
            Col::Owner => ("Owner", None, Align2::LEFT_CENTER),
            Col::Size => ("Size", Some(SortKey::Size), Align2::RIGHT_CENTER),
            Col::Kind => ("Kind", Some(SortKey::Kind), Align2::LEFT_CENTER),
            Col::Modified => ("Modified", Some(SortKey::Modified), Align2::LEFT_CENTER),
            Col::Created => ("Created", Some(SortKey::Created), Align2::LEFT_CENTER),
            Col::Accessed => ("Accessed", Some(SortKey::Accessed), Align2::LEFT_CENTER),
            Col::Dims => ("Dimensions", Some(SortKey::Dimensions), Align2::RIGHT_CENTER),
            Col::Duration => ("Duration", Some(SortKey::Duration), Align2::RIGHT_CENTER),
            Col::Git => ("Git", None, Align2::LEFT_CENTER),
        }
    }

    /// A size cut short would read as another one: it keeps the room for its digits.
    /// The width it shrinks to in a narrow pane before it goes.
    fn compact(self) -> f32 {
        match self {
            Col::Owner => 72.0,
            Col::Kind => 90.0,
            Col::Perms => 92.0,
            Col::Size => 66.0,
            Col::Dims => 84.0,
            Col::Duration => 60.0,
            Col::Git => 30.0,
            Col::Modified | Col::Created | Col::Accessed => f32::INFINITY,
        }
    }

    fn min_width(self) -> f32 {
        if self == Col::Size { 60.0 } else { 36.0 }
    }
}

/// The title row of a group: an arrow that folds it, its name, how many items it has, a line.
fn paint_head(ui: &egui::Ui, rect: Rect, resp: &egui::Response, label: &str, count: usize, folded: bool, dc: &DrawCtx) {
    let pal = dc.pal;
    let painter = ui.painter_at(rect);
    if resp.hovered() {
        painter.rect_filled(rect.shrink2(Vec2::new(2.0, 0.0)), CornerRadius::same(4), pal.surface_hover);
    }
    let cy = rect.center().y;
    let color = if resp.hovered() { pal.text } else { pal.muted };
    crate::lineicons::paint_turned(&painter, Pos2::new(rect.left() + 18.0, cy), 12.0, "chev", color, if folded { 0.0 } else { std::f32::consts::FRAC_PI_2 });
    let (name_px, col_px) = text_px(dc.cfg);
    let g = painter.layout_no_wrap(label.to_string(), FontId::new(name_px - 1.0, FontFamily::Name("bold".into())), pal.text);
    let gw = g.size().x;
    let x = rect.left() + 32.0;
    painter.galley(Pos2::new(x, cy - g.size().y / 2.0), g, pal.text);
    let n = painter.layout_no_wrap(count.to_string(), FontId::proportional(col_px), pal.subtle);
    let nw = n.size().x;
    painter.galley(Pos2::new(x + gw + 8.0, cy - n.size().y / 2.0), n, pal.subtle);
    let from = x + gw + nw + 18.0;
    if from < rect.right() - 12.0 {
        painter.hline(from..=rect.right() - 12.0, cy, Stroke::new(1.0, pal.border));
    }
}

/// The empty strip on either side of the list's rows, as in Dolphin: a selection rectangle
/// starts there and the folder's menu opens there also when the rows fill the pane. Less of it
/// in a narrow pane.
fn gutter(width: f32) -> f32 {
    if width < 480.0 { 12.0 } else { 24.0 }
}

/// `text` on one line, cut short with "…" past `width`.
fn elided(painter: &egui::Painter, text: String, font: FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    painter.layout_job(job)
}

/// What the name keeps, its icon included, however wide the columns are made.
const NAME_MIN: f32 = 150.0;

/// The room the columns take, with the gaps and the margins.
fn cols_need(v: &[(Col, f32)]) -> f32 {
    v.iter().map(|(_, w)| w + 10.0).sum::<f32>() + 40.0
}

/// Gives the columns the widths chosen by hand; in a pane too narrow for them the widened
/// ones shrink back towards their own width, so that the name keeps [`NAME_MIN`].
fn fit_widths(v: &mut [(Col, f32)], chosen: &std::collections::BTreeMap<String, f32>, width: f32) {
    let mut extra = vec![0.0; v.len()];
    for ((c, w), extra) in v.iter_mut().zip(&mut extra) {
        if let Some(&to) = chosen.get(c.key()).filter(|w| w.is_finite()) {
            let to = to.max(c.min_width());
            *extra = (to - *w).max(0.0);
            *w = w.min(to);
        }
    }
    let total: f32 = extra.iter().sum();
    // the margins: 8 px on the right, the name's on the left are its own
    let room = (width - v.iter().map(|(_, w)| w + 10.0).sum::<f32>() - 8.0 - NAME_MIN).max(0.0);
    let k = if total > room { room / total } else { 1.0 };
    for ((_, w), extra) in v.iter_mut().zip(extra) {
        *w += extra * k;
    }
}

/// The header's menu (right click): the columns to show, as in Settings, and "Group by".
fn column_menu(resp: &egui::Response, dc: &DrawCtx, group: GroupBy, events: &mut Vec<Event>) {
    resp.context_menu(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let c = dc.cfg;
        let cols = [
            (Col::Perms, c.col_perms),
            (Col::Owner, c.col_owner),
            (Col::Size, c.col_size),
            (Col::Kind, c.col_kind),
            (Col::Modified, c.col_modified),
            (Col::Created, c.col_created),
            (Col::Accessed, c.col_accessed),
            (Col::Dims, c.col_dims),
            (Col::Duration, c.col_duration),
            (Col::Git, c.col_git),
        ];
        for (col, on) in cols {
            let (label, _, _) = col.head();
            if crate::widgets::menu_row(ui, dc.pal, if on { "@check" } else { "" }, tr(label), "", false).clicked() {
                events.push(Event::ColToggle(col.key()));
                ui.close();
            }
        }
        crate::widgets::menu_sep(ui, dc.pal);
        if let Some(g) = group_menu(ui, dc.pal, group) {
            events.push(Event::Group(g));
            ui.close();
        }
    });
}

/// The "Group by" row of a menu and its submenu: the grouping chosen.
pub fn group_menu(ui: &mut egui::Ui, pal: &Palette, now: GroupBy) -> Option<GroupBy> {
    let row = crate::widgets::menu_row(ui, pal, "@sort", tr("Group by"), "", false);
    crate::widgets::glyph(ui.painter(), row.rect.right_center() - Vec2::new(12.0, 0.0), 13.0, "@chev", pal.subtle);
    let mut chosen = None;
    egui::containers::menu::SubMenu::new().show(ui, &row, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for g in GroupBy::ALL {
            if crate::widgets::menu_row(ui, pal, if g == now { "@check" } else { "" }, g.label(), "", false).clicked() {
                chosen = Some(g);
            }
        }
    });
    chosen
}

#[cfg(test)]
mod col_tests {
    use super::*;

    fn widths(chosen: &[(&str, f32)], width: f32) -> Vec<f32> {
        let mut v = vec![(Col::Perms, 92.0), (Col::Size, 66.0), (Col::Modified, 116.0)];
        fit_widths(&mut v, &chosen.iter().map(|(k, w)| (k.to_string(), *w)).collect(), width);
        v.into_iter().map(|(_, w)| w).collect()
    }

    #[test]
    fn chosen_widths_apply() {
        assert_eq!(widths(&[], 900.0), [92.0, 66.0, 116.0]);
        assert_eq!(widths(&[("perms", 50.0), ("modified", 200.0)], 900.0), [50.0, 66.0, 200.0]);
        // never below the least
        assert_eq!(widths(&[("size", 5.0)], 900.0)[1], 60.0);
    }

    #[test]
    fn the_name_keeps_its_room() {
        let w = widths(&[("perms", 400.0), ("modified", 600.0)], 600.0);
        let name = 600.0 - 8.0 - w.iter().map(|w| w + 10.0).sum::<f32>();
        assert!((name - NAME_MIN).abs() < 0.01, "{name}");
        assert!(w[0] > 92.0 && w[2] > 116.0);
    }

    /// One frame of an empty list 900 px wide, the events applied as the app does.
    fn frame(ctx: &egui::Context, pane: &mut Pane, cfg: &mut Config, time: f64, events: Vec<egui::Event>) -> Vec<(Col, f32)> {
        let input =
            egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0))), time: Some(time), events, ..Default::default() };
        let (mut out, mut cols) = (Vec::new(), Vec::new());
        let mut thumbs = Thumbs::new(ctx.clone());
        let mut full = ctx.run_ui(input, |ui| {
            cols = pane.columns(ui, cfg, ui.available_width() - 2.0 * gutter(900.0));
            let mut dc = DrawCtx { cfg, pal: &crate::theme::DARK, thumbs: &mut thumbs, focused: true, cut: &HashSet::new() };
            out = pane.draw_body(ui, &mut dc);
        });
        // nothing paints here, and egui wants to hear it
        full.textures_delta.clear();
        for e in out {
            match e {
                Event::ColWidths(v) => cfg.col_widths.extend(v.into_iter().map(|(k, w)| (k.to_string(), w))),
                Event::ColReset(k) => {
                    cfg.col_widths.remove(k);
                }
                _ => {}
            }
        }
        cols
    }

    #[test]
    fn dragging_an_edge_resizes_the_column() {
        let ctx = egui::Context::default();
        let mut cfg = Config::default();
        let mut pane = Pane::new(Loc::Recent, &cfg);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let before = frame(&ctx, &mut pane, &mut cfg, 0.0, vec![]);
        let (col, w) = *before.last().unwrap();
        assert_eq!(col, Col::Modified);
        let at = Pos2::new(900.0 - gutter(900.0) - 8.0 - w - 5.0, 14.0);
        let to = at - Vec2::new(60.0, 0.0);
        frame(&ctx, &mut pane, &mut cfg, 0.1, vec![egui::Event::PointerMoved(at)]);
        frame(&ctx, &mut pane, &mut cfg, 0.2, vec![button(at, true)]);
        frame(&ctx, &mut pane, &mut cfg, 0.3, vec![egui::Event::PointerMoved(to)]);
        frame(&ctx, &mut pane, &mut cfg, 0.4, vec![egui::Event::PointerMoved(to)]);
        frame(&ctx, &mut pane, &mut cfg, 0.5, vec![button(to, false)]);
        let after = frame(&ctx, &mut pane, &mut cfg, 0.6, vec![]);
        assert!((after.last().unwrap().1 - w - 60.0).abs() < 1.0, "{before:?} {after:?}");
        // the others keep theirs, the sort too, and no selection band starts
        assert_eq!(before[..before.len() - 1], after[..after.len() - 1]);
        assert!(pane.sort == SortKey::Name && pane.rubber.is_none());
        // a double click gives its own width back
        for t in [2.0, 2.1] {
            frame(&ctx, &mut pane, &mut cfg, t, vec![egui::Event::PointerMoved(to), button(to, true)]);
            frame(&ctx, &mut pane, &mut cfg, t + 0.05, vec![button(to, false)]);
        }
        assert_eq!(frame(&ctx, &mut pane, &mut cfg, 3.0, vec![]), before);
    }

    /// The rubber band lights the items it covers in the very frame it reaches them, and lets
    /// go of those it leaves.
    #[test]
    fn the_band_selects_as_it_is_dragged() {
        let meta = std::fs::metadata("Cargo.toml").unwrap();
        for view in [ViewMode::List, ViewMode::Grid, ViewMode::Columns] {
            let ctx = egui::Context::default();
            let cfg = Config::default();
            let mut pane = Pane::new(Loc::Dir("/nowhere".into()), &cfg);
            pane.view = view;
            pane.entries = (0..3).map(|i| Entry::from_meta(format!("/nowhere/{i}").into(), i.to_string(), &meta)).collect();
            pane.top_len = 3;
            pane.refresh(&cfg);
            let mut thumbs = Thumbs::new(ctx.clone());
            let mut time = 0.0;
            // how many are selected, and how many are painted so
            let mut frame = |pane: &mut Pane, events: Vec<egui::Event>| {
                time += 0.1;
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                let mut full = ctx.run_ui(input, |ui| {
                    let mut dc = DrawCtx { cfg: &cfg, pal: &crate::theme::DARK, thumbs: &mut thumbs, focused: true, cut: &HashSet::new() };
                    pane.draw_body(ui, &mut dc);
                });
                full.textures_delta.clear();
                let lit = full.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == crate::theme::DARK.sel)).count();
                (pane.selected.len(), lit)
            };
            let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let (from, to) = (Pos2::new(890.0, 590.0), Pos2::new(2.0, 2.0));
            frame(&mut pane, vec![]);
            frame(&mut pane, vec![egui::Event::PointerMoved(from)]);
            frame(&mut pane, vec![button(from, true)]);
            frame(&mut pane, vec![egui::Event::PointerMoved(from - Vec2::splat(20.0))]);
            assert_eq!(frame(&mut pane, vec![egui::Event::PointerMoved(to)]), (3, 3), "{view:?}");
            assert_eq!(frame(&mut pane, vec![egui::Event::PointerMoved(from - Vec2::splat(20.0))]), (0, 0), "{view:?}");
            frame(&mut pane, vec![egui::Event::PointerMoved(to)]);
            frame(&mut pane, vec![button(to, false)]);
            assert_eq!(frame(&mut pane, vec![]), (3, 3), "{view:?}");
        }
    }

    /// A reload that brings fewer items (the trash after a delete) with the cursor on one of
    /// the gone ones: the old rows pointed past the new list and closed ryfile.
    #[test]
    fn a_shorter_reload_under_the_cursor() {
        let meta = std::fs::metadata("Cargo.toml").unwrap();
        let ctx = egui::Context::default();
        let cfg = Config::default();
        let mut pane = Pane::new(Loc::Dir("/nowhere".into()), &cfg);
        let entry = |i: usize| Entry::from_meta(format!("/nowhere/{i}").into(), i.to_string(), &meta);
        pane.entries = (0..5).map(entry).collect();
        pane.top_len = 5;
        pane.refresh(&cfg);
        pane.cursor = 4;
        let (tx, rx) = channel();
        pane.rx = Some(rx);
        pane.keep_old = true;
        pane.loading = true;
        tx.send(LoadMsg::Batch { generation: pane.generation, entries: (0..2).map(entry).collect(), done: true, error: None }).unwrap();
        pane.poll(&cfg, &ctx);
        assert_eq!(pane.visible.len(), 2);
        assert_eq!(pane.cursor, 1);
        assert_eq!(pane.cursor_entry().map(|e| e.name.as_str()), Some("1"));
    }

    /// With more rows than fit, the strips beside them still start a selection rectangle and
    /// open the folder's menu; on a row both are the row's.
    #[test]
    fn the_strips_beside_the_rows_are_empty_space() {
        let meta = std::fs::metadata("Cargo.toml").unwrap();
        let cfg = Config::default();
        for (x, empty) in [(10.0, true), (880.0, true), (450.0, false)] {
            let ctx = egui::Context::default();
            let mut pane = Pane::new(Loc::Dir("/nowhere".into()), &cfg);
            pane.view = ViewMode::List;
            pane.entries = (0..100).map(|i| Entry::from_meta(format!("/nowhere/{i}").into(), i.to_string(), &meta)).collect();
            pane.top_len = 100;
            pane.refresh(&cfg);
            let mut thumbs = Thumbs::new(ctx.clone());
            let mut time = 0.0;
            let mut frame = |pane: &mut Pane, events: Vec<egui::Event>| {
                time += 0.1;
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                let mut out = Vec::new();
                let mut full = ctx.run_ui(input, |ui| {
                    let mut dc = DrawCtx { cfg: &cfg, pal: &crate::theme::DARK, thumbs: &mut thumbs, focused: true, cut: &HashSet::new() };
                    out = pane.draw_body(ui, &mut dc);
                });
                full.textures_delta.clear();
                out
            };
            let press = |pos, button, pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
            let (at, to) = (Pos2::new(x, 100.0), Pos2::new(450.0, 200.0));
            frame(&mut pane, vec![]);
            frame(&mut pane, vec![egui::Event::PointerMoved(at)]);
            frame(&mut pane, vec![press(at, egui::PointerButton::Secondary, true)]);
            let out = frame(&mut pane, vec![press(at, egui::PointerButton::Secondary, false)]);
            let menu = out.iter().find_map(|e| if let Event::Context(p) = e { Some(p.is_none()) } else { None });
            assert_eq!(menu, Some(empty), "{x}");
            pane.selected.clear();
            frame(&mut pane, vec![press(at, egui::PointerButton::Primary, true)]);
            frame(&mut pane, vec![egui::Event::PointerMoved(at + Vec2::new(0.0, 30.0))]);
            frame(&mut pane, vec![egui::Event::PointerMoved(to)]);
            assert_eq!(pane.rubber_rect.is_some(), empty, "{x}");
            assert_eq!(pane.selected.len() > 2, empty, "{x}");
        }
    }
}
