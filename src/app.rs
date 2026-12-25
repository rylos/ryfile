//! The application: tabs of one or two panes, the clipboard, the actions and the
//! keyboard. The sidebar, the info panel, the dialogs and the transfer window are
//! drawn by their own modules (impl App blocks).

use crate::config::{Config, Conflict, Layout, PaneView, SessionTab, ThemeChoice, ViewMode};
use crate::egui::{self, Key, KeyboardShortcut, Modifiers};
use crate::fsx::{self, Entry};
use crate::i18n::{tr, trf};
use crate::jobs::{self, Manager, Op, Spec};
use crate::pane::{Event, Loc, Pane};
use crate::preview::Preview;
use crate::space::Space;
use crate::theme::{self, Palette};
use crate::thumbs::Thumbs;
use crate::usercmd::{self, Action};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct Tab {
    pub panes: Vec<Pane>,
    pub focus: usize,
    /// stays the same while the tab moves along the bar (the order of use of Ctrl+Tab)
    pub id: u64,
    /// a pinned tab stays first and is not closed until unpinned
    pub pinned: bool,
    /// the navigation lock: the other pane follows the moves (link.rs)
    pub lock: bool,
    /// how many steps back and forward the two panes' histories are in step
    pub in_step: (usize, usize),
}

/// Ctrl+Tab's list of the tabs, last used first, shown while Ctrl is held.
pub struct Switcher {
    /// the tabs' ids in the order of use
    pub order: Vec<u64>,
    /// the highlighted row
    pub sel: usize,
}

impl Tab {
    pub fn pane(&self) -> &Pane {
        &self.panes[self.focus.min(self.panes.len() - 1)]
    }
    pub fn pane_mut(&mut self) -> &mut Pane {
        let i = self.focus.min(self.panes.len() - 1);
        &mut self.panes[i]
    }
}

#[derive(Clone)]
pub struct Clip {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

pub enum Undo {
    Renamed(Vec<(PathBuf, PathBuf)>),
    Created(Vec<PathBuf>),
    Moved(Vec<(PathBuf, PathBuf)>),
    Trashed(Vec<(PathBuf, PathBuf)>),
}

pub enum Dialog {
    None,
    NewFolder {
        dir: PathBuf,
        name: String,
        file: bool,
        fresh: bool,
    },
    /// an image on the clipboard saved as a file: its name asked first
    PasteImage {
        dir: PathBuf,
        name: String,
        fresh: bool,
        bytes: Vec<u8>,
    },
    ConfirmDelete {
        paths: Vec<PathBuf>,
    },
    ConfirmEmptyTrash,
    /// a file chooser saving over files that are there (`paths` is the whole answer)
    ConfirmReplace {
        paths: Vec<PathBuf>,
        existing: Vec<PathBuf>,
    },
    Compress {
        paths: Vec<PathBuf>,
        dir: PathBuf,
        name: String,
        fresh: bool,
        format: crate::archive::Format,
        level: crate::archive::Level,
    },
    /// the tags (and the comment) of the selection (marks.rs)
    Tags(Box<crate::marks::TagsForm>),
    SelectPattern {
        add: bool,
        pattern: String,
        fresh: bool,
    },
    BatchRename(crate::rename::BatchRename),
    OpenWith {
        files: Vec<PathBuf>,
        apps: Vec<crate::open::App>,
        all: bool,
        filter: String,
        apps_all: Vec<crate::open::App>,
    },
    DropMenu {
        target: PathBuf,
        paths: Vec<PathBuf>,
    },
    CopyTo {
        op: Op,
        paths: Vec<PathBuf>,
        dest: String,
        verify: bool,
        fresh: bool,
    },
    Connect(Box<crate::dialogs::ConnForm>),
    /// the advanced search (Ctrl+Alt+F)
    AdvSearch(Box<crate::dialogs::AdvForm>),
    /// a favorite's name in the sidebar
    RenameFavorite {
        path: PathBuf,
        name: String,
        fresh: bool,
    },
    RenameSection {
        key: String,
        name: String,
        default: String,
        fresh: bool,
    },
    Describe {
        key: PathBuf,
        name: String,
        text: String,
        fresh: bool,
    },
    RenameConn {
        id: String,
        name: String,
        fresh: bool,
    },
    DeleteConn {
        id: String,
        name: String,
    },
    /// the password of an archive, to browse it or take items out (`wrong`: the last one
    /// given was not it), and what to do with it
    ArchivePassword {
        archive: PathBuf,
        password: String,
        wrong: bool,
        fresh: bool,
        then: AfterPassword,
    },
    /// the open tabs kept under a name
    SaveLayout {
        name: String,
        fresh: bool,
    },
    RenameLayout {
        old: String,
        name: String,
        fresh: bool,
    },
    DeleteLayout {
        name: String,
    },
}

/// What waits for an archive's password.
pub enum AfterPassword {
    /// the folders and the quick look showing the archive read again
    Retry,
    /// items copied out of it
    Job(Spec),
}

pub struct CtxMenu {
    pub pos: egui::Pos2,
    pub target: Option<PathBuf>,
    pub opened: Instant,
}

pub struct Toast {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

pub struct App {
    /// files dragged to and from other applications (Wayland)
    pub dnd: crate::dnd::Dnd,
    /// the hint of a drag over a folder: the files, the folder, the keys held, what it says
    pub drop_hint: Option<(std::sync::Arc<crate::pane::DragPayload>, PathBuf, Modifiers, Option<String>)>,
    pub editor: Option<crate::editor::Editor>,
    pub assoc: Option<crate::assoc_ui::Assoc>,
    pub cfg: Config,
    pub pal: Palette,
    pub tabs: Vec<Tab>,
    pub cur: usize,
    pub closed: Vec<Vec<Loc>>,
    /// the id the next tab takes
    pub next_tab_id: u64,
    /// the tabs' ids, last used first
    pub mru: Vec<u64>,
    pub switcher: Option<Switcher>,
    pub jobs: Manager,
    pub handled_jobs: HashSet<u64>,
    pub thumbs: Thumbs,
    pub preview: Option<Preview>,
    /// the window made full screen for a video of the quick look: given back when it closes
    pub media_fullscreen: bool,
    pub clip: Option<Clip>,
    pub cut_set: HashSet<PathBuf>,
    pub undo: Vec<Undo>,
    pub toasts: Vec<Toast>,
    pub dialog: Dialog,
    pub ctx_menu: Option<CtxMenu>,
    /// the folder icon picker (iconpick.rs)
    pub icon_pick: Option<crate::iconpick::IconPick>,
    pub space: Option<Space>,
    /// the duplicate finder and the synchronization of the panes
    pub tools: crate::tools::Tools,
    pub settings_open: bool,
    pub keys_open: bool,
    pub about_open: bool,
    /// the advanced search's last criteria: the dialog opens with them
    pub adv_last: crate::search::Criteria,
    pub drawer_open: bool,
    pub job_window: Option<u64>,
    /// the transfer window's chart state and texts between frames
    pub job_view: crate::transfers::JobView,
    pub limit: u64,
    pub info: crate::info::InfoState,
    pub devices: Vec<crate::devices::Device>,
    pub devices_at: Instant,
    pub bookmarks: Vec<(PathBuf, String)>,
    pub user_dirs: Vec<(String, PathBuf)>,
    pub trash_empty: bool,
    pub ctx: egui::Context,
    pub last_title: String,
    /// The info panel's width when last drawn, to know whether it leaves the files room.
    pub info_width: f32,
    /// The side panels drawn in this frame (sidebar, info): a narrow window leaves some out
    pub panels_shown: (bool, bool),
    /// The panel asked for last in a window too narrow for both: Some(true) the info panel
    pub info_first: Option<bool>,
    pub split_ratio: f32,
    pub pending_tab: bool,
    pub pending_clip: Option<ClipAct>,
    pub auto_opened: HashSet<u64>,
    /// files inside an archive to open once its password is given
    pub pw_open: Option<(Vec<PathBuf>, Option<crate::open::App>)>,
    pub confirm_quit: bool,
    pub quitting: bool,
    /// paths of an external clipboard offer already pasted (cut) or cancelled
    pub spent_clip: Option<Vec<PathBuf>>,
    /// the image on the system clipboard when ryfile copied a server's items: older than
    /// them, it does not take their place at the paste
    pub spent_image: Option<u64>,
    pub pane_rects: Vec<(usize, egui::Rect)>,
    pub side_rx: Option<std::sync::mpsc::Receiver<SideInfo>>,
    pub side_busy: bool,
    pub bg_rx: std::sync::mpsc::Receiver<BgDone>,
    pub bg_tx: std::sync::mpsc::Sender<BgDone>,
    pub fav_ok: std::collections::HashMap<PathBuf, bool>,
    pub usage: std::collections::HashMap<PathBuf, (u64, u64)>,
    pub side_tree: crate::sidebar::SideTree,
    /// another application's Open or Save dialog (chooser_ui.rs): None in a ryfile window
    pub chooser: Option<Box<crate::chooser_ui::Chooser>>,
}

/// What the sidebar shows, read off the interface thread.
pub struct SideInfo {
    pub devices: Vec<crate::devices::Device>,
    pub usage: std::collections::HashMap<PathBuf, (u64, u64)>,
    pub bookmarks: Vec<(PathBuf, String)>,
    pub fav_ok: std::collections::HashMap<PathBuf, bool>,
    pub trash_empty: bool,
}

/// A slow action finished on its thread.
pub enum BgDone {
    Toast(String, bool),
    Navigate(PathBuf),
    NewTab(PathBuf),
    Reload,
    /// a file read for the editor: its bytes, and whether it is read-only
    Edit(PathBuf, Vec<u8>, bool),
    /// files inside an archive that wait for its password to open (with that application)
    OpenAfterPassword(Vec<PathBuf>, Option<crate::open::App>),
    /// whether the folder a pane is to follow to exists (link.rs)
    Follow(crate::link::Follow),
}

pub enum ClipAct {
    Copy,
    Cut,
    Paste(String),
}

impl App {
    pub fn new(cc: &eframe::CreationContext, start: Vec<PathBuf>) -> Self {
        crate::instance::set_window(Some(cc.egui_ctx.clone()));
        Self::build(cc, start, None)
    }

    /// The window of a file chooser's dialog, in the folder the application asked for.
    pub fn new_chooser(cc: &eframe::CreationContext, session: crate::chooser::Session) -> Self {
        *session.shared.ctx.lock().unwrap() = Some(cc.egui_ctx.clone());
        let chooser = crate::chooser_ui::Chooser::new(session);
        let start = vec![chooser.start()];
        let mut app = Self::build(cc, start, Some(Box::new(chooser)));
        app.chooser_filter_changed();
        app
    }

    fn build(cc: &eframe::CreationContext, start: Vec<PathBuf>, chooser: Option<Box<crate::chooser_ui::Chooser>>) -> Self {
        crate::clip::attach(&cc.egui_ctx);
        crate::trace("window and GL ready");
        let ctx = cc.egui_ctx.clone();
        let cfg = Config::load();
        usercmd::check(&cfg);
        crate::trace("config");
        let (bg_tx, bg_rx) = std::sync::mpsc::channel();
        crate::setup_fonts(&ctx);
        crate::trace("fonts");
        let pal = if cfg.theme == ThemeChoice::Dark { theme::DARK } else { theme::LIGHT };
        let mut app = App {
            dnd: crate::dnd::Dnd::attach(cc),
            drop_hint: None,
            editor: None,
            assoc: None,
            pal,
            tabs: Vec::new(),
            cur: 0,
            closed: Vec::new(),
            next_tab_id: 0,
            mru: Vec::new(),
            switcher: None,
            jobs: Manager::new(ctx.clone()),
            handled_jobs: HashSet::new(),
            thumbs: Thumbs::new(ctx.clone()),
            preview: None,
            media_fullscreen: false,
            clip: None,
            cut_set: HashSet::new(),
            undo: Vec::new(),
            toasts: Vec::new(),
            dialog: Dialog::None,
            ctx_menu: None,
            icon_pick: None,
            space: None,
            tools: Default::default(),
            settings_open: false,
            keys_open: false,
            about_open: false,
            adv_last: Default::default(),
            drawer_open: false,
            job_window: None,
            job_view: Default::default(),
            limit: 0,
            info: Default::default(),
            devices: Vec::new(),
            devices_at: Instant::now() - Duration::from_secs(60),
            bookmarks: crate::config::gtk_bookmarks(),
            user_dirs: crate::config::user_dirs(),
            trash_empty: true,
            ctx: ctx.clone(),
            last_title: String::new(),
            info_width: 290.0,
            panels_shown: (false, false),
            info_first: None,
            split_ratio: 0.5,
            pending_tab: false,
            pending_clip: None,
            auto_opened: HashSet::new(),
            pw_open: None,
            confirm_quit: false,
            quitting: false,
            spent_clip: None,
            spent_image: None,
            pane_rects: Vec::new(),
            side_rx: None,
            side_busy: false,
            bg_rx,
            bg_tx,
            fav_ok: Default::default(),
            usage: Default::default(),
            side_tree: Default::default(),
            chooser,
            cfg,
        };
        app.limit = app.cfg.speed_limit;
        app.apply_style();
        if !start.is_empty() {
            for p in start {
                // on a server: opened as it is, an archive in the path taken as one (no
                // round trip to the server before the window shows)
                if let Some((id, parts)) = crate::vfs::split(&p) {
                    if let Some(i) = parts.iter().position(|x| crate::arcfs::format(x).is_some()) {
                        crate::arcfs::remember(&crate::conns::join(&id, &parts[..=i]));
                    }
                    app.add_tab(Loc::Dir(p), None);
                    continue;
                }
                // an archive, or a folder inside one, opens as a folder (rynas's File does
                // when it is asked to show one)
                if !p.is_dir()
                    && let Some((root, _)) = crate::arcfs::locate(&p)
                {
                    crate::arcfs::remember(&root);
                    app.add_tab(Loc::Dir(p), None);
                    continue;
                }
                let (dir, select) = if p.is_dir() { (p, None) } else { (p.parent().map(Path::to_path_buf).unwrap_or_else(fsx::home), Some(p)) };
                app.add_tab(Loc::Dir(dir), None);
                if let Some(s) = select {
                    app.tab_mut().pane_mut().select_after = Some(vec![s]);
                }
            }
        } else if app.cfg.start_in == crate::config::StartIn::Folder {
            let dir = app.cfg.chosen_folder();
            app.add_tab(Loc::Dir(dir), None);
        } else if app.cfg.start_in == crate::config::StartIn::Last && !app.cfg.session.is_empty() {
            let session = app.cfg.session.clone();
            for t in session {
                let place = |p: &Path| p.is_dir() || !crate::vfs::is_remote(p) && crate::arcfs::locate(p).is_some();
                let left = if place(&t.left) { t.left } else { fsx::home() };
                let right = t.right.map(|r| if place(&r) { r } else { fsx::home() });
                app.add_tab(Loc::Dir(left), right.map(Loc::Dir));
                app.tab_mut().pinned = t.pinned;
                app.tab_mut().lock = t.lock;
            }
            app.cur = app.cfg.session_current.min(app.tabs.len() - 1);
            app.pinned_first();
        } else {
            app.add_tab(Loc::Dir(fsx::home()), None);
        }
        crate::trace("app ready");
        app
    }

    pub fn apply_style(&mut self) {
        crate::i18n::set(crate::i18n::Lang::from_code(&self.cfg.language));
        crate::iconpick::set(&self.cfg.folder_icons);
        crate::sidebar::set_descriptions(&self.cfg.descriptions);
        self.pal = if self.cfg.theme == ThemeChoice::Dark { theme::DARK } else { theme::LIGHT };
        self.ctx.set_visuals(self.pal.visuals());
        self.ctx.set_zoom_factor(self.cfg.ui_scale.clamp(0.6, 2.5));
        self.ctx.global_style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(6.0, 0.0);
            s.spacing.button_padding = egui::vec2(8.0, 4.0);
            s.spacing.interact_size.y = 24.0;
            s.interaction.selectable_labels = false;
            s.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
            s.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
            s.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(11.5));
            s.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(18.0));
            s.text_styles.insert(egui::TextStyle::Monospace, egui::FontId::monospace(12.5));
        });
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.cur]
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.cur]
    }
    pub fn pane(&self) -> &Pane {
        self.tab().pane()
    }
    pub fn pane_mut(&mut self) -> &mut Pane {
        let i = self.cur;
        self.tabs[i].pane_mut()
    }

    pub fn add_tab(&mut self, left: Loc, right: Option<Loc>) {
        // a file chooser keeps to its one pane: a folder to open there is gone into
        if self.chooser.is_some() && !self.tabs.is_empty() {
            self.navigate(left);
            return;
        }
        let locs = std::iter::once(left).chain(right).map(|l| (l, None)).collect();
        self.push_tab(locs, 0, false);
    }

    /// A new last tab of these panes (a view and sort each, or the settings'), shown.
    fn push_tab(&mut self, locs: Vec<(Loc, Option<PaneView>)>, focus: usize, pinned: bool) {
        let mut panes = Vec::new();
        for (loc, view) in locs {
            let mut p = Pane::new(loc, &self.cfg);
            if let Some(v) = view {
                (p.view, p.sort, p.ascending) = (v.view, v.sort, v.ascending);
            }
            p.reload(&self.ctx);
            panes.push(p);
        }
        self.next_tab_id += 1;
        let focus = focus.min(panes.len().saturating_sub(1));
        self.tabs.push(Tab { panes, focus, id: self.next_tab_id, pinned, lock: false, in_step: (0, 0) });
        self.cur = self.tabs.len() - 1;
    }

    /// The pinned tabs before the others, each group in its order; the same tab shown.
    pub fn pinned_first(&mut self) {
        let shown = self.tabs.get(self.cur).map(|t| t.id);
        self.tabs.sort_by_key(|t| !t.pinned);
        self.cur = self.tabs.iter().position(|t| Some(t.id) == shown).unwrap_or(0);
    }

    pub fn toggle_pin(&mut self, i: usize) {
        if let Some(t) = self.tabs.get_mut(i) {
            t.pinned = !t.pinned;
            self.pinned_first();
        }
    }

    pub fn new_tab_here(&mut self) {
        let loc = match self.cfg.new_tab_in {
            crate::config::NewTabIn::Current => self.pane().loc.clone(),
            crate::config::NewTabIn::Home => Loc::Dir(fsx::home()),
            crate::config::NewTabIn::Folder => Loc::Dir(self.cfg.chosen_folder()),
        };
        self.add_tab(loc, None);
    }

    pub fn close_tab(&mut self, i: usize) {
        if self.tabs.get(i).is_some_and(|t| t.pinned) {
            self.toast(tr("The tab is pinned: unpin it to close it"), false);
            return;
        }
        if self.tabs.len() <= 1 {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let t = self.tabs.remove(i);
        self.mru.retain(|&x| x != t.id);
        self.closed.push(t.panes.iter().map(|p| p.loc.clone()).collect());
        if self.cur >= self.tabs.len() || self.cur > i {
            self.cur = self.cur.saturating_sub(1);
        }
    }

    pub fn reopen_tab(&mut self) {
        if let Some(locs) = self.closed.pop() {
            let mut it = locs.into_iter();
            if let Some(l) = it.next() {
                self.add_tab(l, it.next());
            }
        }
    }

    pub fn toggle_split(&mut self) {
        if self.chooser.is_some() {
            return;
        }
        let ctx = self.ctx.clone();
        let cfg = self.cfg.clone();
        let t = self.tab_mut();
        if t.panes.len() == 2 {
            let keep = t.focus;
            let p = t.panes.remove(keep);
            t.panes = vec![p];
            t.focus = 0;
        } else {
            let mut q = Pane::new(t.pane().loc.clone(), &cfg);
            q.reload(&ctx);
            t.panes.push(q);
            t.focus = 1;
        }
    }

    pub fn other_pane_dir(&self) -> Option<PathBuf> {
        let t = self.tab();
        if t.panes.len() < 2 {
            return None;
        }
        t.panes[1 - t.focus.min(1)].dir().map(Path::to_path_buf)
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toasts.push(Toast { text: text.into(), error, at: Instant::now() });
    }

    pub fn navigate(&mut self, loc: Loc) {
        let ctx = self.ctx.clone();
        self.pane_mut().go(loc, &ctx);
    }

    // ---- opening ----

    pub fn open_path(&mut self, path: &Path) {
        if self.chooser.is_some() {
            self.chooser_open(path);
            return;
        }
        let known =
            self.pane().entries.iter().find(|e| e.path == path).cloned().or_else(|| if crate::arcfs::fetched(path) { None } else { Entry::read(path).ok() });
        // an archive opens like a folder (rynas's `open`: not one inside another)
        if let Some(e) = known.as_ref().filter(|e| crate::arcfs::browsable(e)) {
            crate::arcfs::remember(&e.path);
            self.navigate(Loc::Dir(e.path.clone()));
            return;
        }
        if crate::arcfs::fetched(path) {
            match known {
                Some(e) if e.is_dir_like() => self.navigate(Loc::Dir(e.path)),
                _ => self.open_remote(vec![path.to_path_buf()], None),
            }
            return;
        }
        let Ok(e) = Entry::read(path) else { return };
        if self.pane().loc == Loc::Trash {
            self.preview = Some(Preview::open(e.path.clone(), self.pal.dark, &self.ctx));
            return;
        }
        if e.is_dir_like() {
            self.navigate(Loc::Dir(e.path.clone()));
            return;
        }
        if let Err(err) = crate::open::open_default(&[e.path]) {
            self.toast(err, true);
        }
    }

    /// Remote files and files inside an archive open from a local copy fetched in the
    /// background (`app`: with that application, otherwise the default one).
    pub fn open_remote(&mut self, files: Vec<PathBuf>, app: Option<crate::open::App>) {
        // fetched first only what can be opened no other way (see `direct`)
        let bridged = crate::bridge::available();
        let fetch = files.iter().filter(|f| crate::arcfs::inside(f) || (!crate::stream::streams(f) && !bridged)).count();
        if fetch > 0 {
            self.toast(trf("Fetching {}…", &[&plural(fetch, "file", "files")]), false);
        }
        self.in_background(move || {
            let mut local = Vec::new();
            for f in &files {
                // a URL only for an application known to open the type: xdg-open would give it
                // to the browser, which downloads it
                let play = app.is_some() || !crate::open::apps_for(&crate::open::mime_of(f, false)).is_empty();
                if let Some(p) = direct(f, play) {
                    local.push(p);
                    continue;
                }
                match crate::arcfs::local_copy(f, 4 << 30) {
                    Ok(p) => local.push(p),
                    // the archive's password is asked: they open once it is given
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && crate::arcfs::inside(f) => {
                        return vec![BgDone::OpenAfterPassword(files.clone(), app.clone())];
                    }
                    Err(e) => {
                        return vec![BgDone::Toast(format!("{}: {}", f.file_name().unwrap_or_default().to_string_lossy(), crate::vfs::describe(&e)), true)];
                    }
                }
            }
            let r = match &app {
                Some(a) => crate::open::launch(a, &local),
                None => crate::open::open_default(&local),
            };
            match r {
                Ok(()) => vec![],
                Err(e) => vec![BgDone::Toast(e, true)],
            }
        });
    }

    pub fn open_selection(&mut self) {
        if self.chooser.is_some() {
            self.chooser_open_selection();
            return;
        }
        let targets = self.pane().targets();
        if targets.len() == 1 {
            self.open_path(&targets[0]);
            return;
        }
        if targets.iter().any(|t| crate::arcfs::fetched(t)) {
            let ents: Vec<Entry> = self.pane().entries.iter().filter(|e| targets.contains(&e.path)).cloned().collect();
            let (dirs, files): (Vec<Entry>, Vec<Entry>) = ents.into_iter().partition(|e| e.is_dir_like());
            for d in dirs {
                self.add_tab(Loc::Dir(d.path), None);
            }
            if !files.is_empty() {
                self.open_remote(files.into_iter().map(|e| e.path).collect(), None);
            }
            return;
        }
        let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) = targets.into_iter().partition(|p| p.is_dir());
        for d in dirs {
            self.add_tab(Loc::Dir(d), None);
        }
        if !files.is_empty()
            && let Err(e) = crate::open::open_default(&files)
        {
            self.toast(e, true);
        }
    }

    pub fn open_with(&mut self, files: Vec<PathBuf>) {
        let Some(first) = files.first() else { return };
        let mime = crate::open::mime_of(first, !crate::vfs::is_remote(first) && first.is_dir());
        let apps = crate::open::apps_for(&mime);
        let all = apps.is_empty();
        self.dialog = Dialog::OpenWith { files, apps, all, filter: String::new(), apps_all: Vec::new() };
    }

    /// Opens a file in the editor, read on a thread.
    pub fn edit_file(&mut self, path: PathBuf) {
        if crate::arcfs::inside(&path) {
            self.toast(crate::arcfs::read_only_text(), false);
            return;
        }
        let size = self.pane().entries.iter().find(|e| e.path == path).map(|e| e.size).unwrap_or(0);
        if size > crate::editor::MAX_SIZE {
            self.toast(trf("Too big for the editor ({})", &[&fsx::human(size)]), true);
            return;
        }
        self.in_background(move || {
            let read = if crate::vfs::is_remote(&path) { crate::vfs::read_head(&path, crate::editor::MAX_SIZE as usize + 1) } else { std::fs::read(&path) };
            match read {
                Ok(b) if b.len() as u64 > crate::editor::MAX_SIZE => vec![BgDone::Toast(tr("Too big for the editor").into(), true)],
                Ok(b) => {
                    let ro = !crate::vfs::is_remote(&path) && !fsx::writable(&path);
                    vec![BgDone::Edit(path, b, ro)]
                }
                Err(e) => vec![BgDone::Toast(trf("Cannot open: {}", &[&crate::vfs::describe(&e)]), true)],
            }
        });
    }

    /// The folders `]` in the filter box offers (fayt.rs): the favorites, the folders this
    /// pane and the others were in lately, the subfolders of this one.
    pub fn jump_candidates(&self, tab: usize, side: usize) -> Vec<(PathBuf, crate::fayt::Source)> {
        use crate::fayt::Source;
        let here = &self.tabs[tab].panes[side];
        let mut out: Vec<(PathBuf, Source)> = self.fav_entries().into_iter().map(|f| (f.path, Source::Favorite)).collect();
        let others = self.tabs.iter().flat_map(|t| t.panes.iter()).filter(|p| !std::ptr::eq(*p, here));
        let seen = here.history().chain(others.flat_map(|p| std::iter::once(&p.loc).chain(p.history())));
        out.extend(seen.filter_map(|l| l.path()).filter(|d| Some(*d) != here.dir()).map(|d| (d.to_path_buf(), Source::Recent)));
        out.extend(here.entries.iter().filter(|e| e.is_dir_like() && e.path.parent() == here.dir()).map(|e| (e.path.clone(), Source::Subfolder)));
        out
    }

    /// Runs a command typed in the filter box (`>`) in the pane's folder: in a terminal, or
    /// silently with its exit status told at the end. Local folders only.
    pub fn run_filter_command(&mut self, tab: usize, side: usize, cmd: String, silent: bool) {
        let dir = self.tabs[tab].panes[side].dir().map(Path::to_path_buf);
        let Some(dir) = dir.filter(|d| crate::vfs::split(d).is_none() && !crate::arcfs::in_archive(d)) else {
            self.toast(tr("Commands run only in local folders"), true);
            return;
        };
        if !silent {
            if let Err(e) = crate::open::open_terminal_in(&crate::fayt::terminal_argv(&cmd), &self.cfg.terminal, &dir) {
                self.toast(e, true);
            }
            return;
        }
        self.in_background(move || {
            let msg = match crate::fayt::run_silently(&cmd, &dir) {
                Ok(st) if st.success() => BgDone::Toast(trf("Done: {}", &[&cmd]), false),
                Ok(st) => match st.code() {
                    Some(c) => BgDone::Toast(trf("{} ended with status {}", &[&cmd, &c]), true),
                    None => BgDone::Toast(trf("{} was stopped", &[&cmd]), true),
                },
                Err(e) => BgDone::Toast(trf("Cannot run {}: {}", &[&cmd, &e]), true),
            };
            vec![msg, BgDone::Reload]
        });
    }

    pub fn terminal_here(&mut self) {
        let dir = self.pane().dir().map(Path::to_path_buf).unwrap_or_else(fsx::home);
        self.terminal_at(&dir);
    }

    /// A terminal in `dir`. On a server, as Dolphin's: SFTP through ssh into the folder,
    /// SMB in the share where it is mounted here (cifs, gvfs, autofs's /smb), otherwise (and
    /// a phone) in the folder's local path through the FUSE bridge.
    pub fn terminal_at(&mut self, dir: &Path) {
        if crate::arcfs::in_archive(dir) {
            return;
        }
        let Some((id, parts)) = crate::vfs::split(dir) else {
            if let Err(e) = crate::open::open_terminal(dir, &self.cfg.terminal) {
                self.toast(e, true);
            }
            return;
        };
        let Some(c) = crate::vfs::connection(&id) else { return };
        let term = self.cfg.terminal.clone();
        match c.kind {
            crate::conns::Kind::Sftp => {
                let path = format!("/{}", parts.join("/"));
                if let Err(e) = crate::open::open_terminal_running(&crate::open::ssh_command(&c, &path), &term) {
                    self.toast(e, true);
                }
            }
            // the share where the system mounts it (cifs, gvfs, autofs), otherwise through the
            // bridge; finding the mount may wait on autofs, the bridge on the server: on a thread
            crate::conns::Kind::Smb => {
                let dir = dir.to_path_buf();
                self.in_background(move || {
                    let system = parts.first().and_then(|share| crate::open::smb_local(&c.host, share)).map(|mut local| {
                        for p in &parts[1..] {
                            local.push(p);
                        }
                        local
                    });
                    match system.or_else(|| crate::bridge::local(&dir)) {
                        Some(local) => match crate::open::open_terminal(&local, &term) {
                            Ok(()) => Vec::new(),
                            Err(e) => vec![BgDone::Toast(e, true)],
                        },
                        None => match parts.first() {
                            Some(share) => vec![BgDone::Toast(
                                trf(
                                    "{} is not mounted on this computer: a terminal needs the share mounted (cifs, gvfs or autofs)",
                                    &[&format!("\\\\{}\\{}", c.host, share)],
                                ),
                                true,
                            )],
                            None => vec![BgDone::Toast(tr("Open a share first: the terminal opens inside one").into(), true)],
                        },
                    }
                });
            }
            // a phone through the bridge
            crate::conns::Kind::Mtp => {
                let dir = dir.to_path_buf();
                self.in_background(move || match crate::bridge::local(&dir) {
                    Some(local) => match crate::open::open_terminal(&local, &term) {
                        Ok(()) => Vec::new(),
                        Err(e) => vec![BgDone::Toast(e, true)],
                    },
                    None => vec![BgDone::Toast(tr("A phone has no terminal").into(), true)],
                });
            }
        }
    }

    // ---- user commands ----

    /// Runs the user's command number `i` (usercmd.rs) in the folder: on the selected
    /// items, or with `items` on the item under the cursor too.
    pub fn run_command(&mut self, i: usize, items: bool) {
        let Some(c) = self.cfg.commands.get(i).cloned() else { return };
        let Some(dir) = self.pane().dir().map(Path::to_path_buf) else { return };
        if !crate::usercmd::runs_in(&dir) {
            self.toast(tr("Commands run only in folders of this computer"), true);
            return;
        }
        let files = if items || !self.pane().selected.is_empty() { self.pane().targets() } else { Vec::new() };
        let other = self.other_pane_dir().filter(|d| crate::usercmd::runs_in(d));
        let line = crate::usercmd::expand(&c.command, &files, &dir, other.as_deref());
        let mut cmd = if c.terminal {
            // the terminal stays open on what the command wrote, until Enter
            let mut script = line;
            script.push("\nprintf '\\n%s ' \"$0\"; read -r _");
            let argv = crate::open::terminal_running(&["sh".into(), "-c".into()], &self.cfg.terminal);
            let mut cmd = std::process::Command::new(&argv[0]);
            cmd.args(&argv[1..]).arg(script).arg(tr("Press Enter to close"));
            cmd
        } else {
            let mut cmd = std::process::Command::new("sh");
            cmd.arg("-c").arg(line);
            cmd
        };
        cmd.current_dir(&dir).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null());
        cmd.stderr(if c.terminal { std::process::Stdio::null() } else { std::process::Stdio::piped() });
        // SAFETY: setsid in the child before exec
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
                libc::setsid();
                Ok(())
            });
        }
        let name = c.name.clone();
        self.in_background(move || {
            let out = match cmd.spawn().and_then(|ch| ch.wait_with_output()) {
                Ok(o) => o,
                Err(e) => return vec![BgDone::Toast(format!("{name}: {}", fsx::describe(&e)), true)],
            };
            let mut done = Vec::new();
            if !out.status.success() {
                // the last line it wrote, or its exit code
                let err = String::from_utf8_lossy(&out.stderr);
                let last = err.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string);
                let why = last.unwrap_or_else(|| out.status.code().map_or_else(|| tr("stopped").to_string(), |n| trf("exit code {}", &[&n])));
                done.push(BgDone::Toast(format!("{name}: {why}"), true));
            }
            if c.refresh {
                done.push(BgDone::Reload);
            }
            done
        });
    }

    // ---- clipboard ----

    pub fn set_clip(&mut self, cut: bool) {
        let paths = self.pane().targets();
        if paths.is_empty() || self.pane().loc == Loc::Trash {
            return;
        }
        // nothing moves out of an archive: said at once
        if cut && self.read_only_here() {
            return;
        }
        if paths.iter().any(|p| crate::arcfs::fetched(p)) {
            // a server's items (and an archive's) are ryfile's alone: what the system clipboard holds now must
            // not take their place at the paste
            self.spent_clip = crate::clip::files().map(|(p, _)| p);
            self.spent_image = crate::clip::image().map(|(b, _)| image_key(&b));
            if !crate::clip::wayland() {
                // X11: egui-winit turns Ctrl+V into a paste only when the clipboard holds
                // text; the paths as text (not file:// URIs: nothing to read there) keep it so
                self.ctx.copy_text(paths.iter().map(|p| crate::vfs::display(p)).collect::<Vec<_>>().join("\n"));
            }
            self.cut_set = if cut { paths.iter().cloned().collect() } else { HashSet::new() };
            let n = paths.len();
            self.clip = Some(Clip { paths, cut });
            let what = plural(n, "item", "items");
            self.toast(if cut { trf("Cut {}", &[&what]) } else { trf("Copied {}", &[&what]) }, false);
            return;
        }
        crate::clip::offer(&paths, cut);
        if !crate::clip::wayland() {
            // X11: the paths as text, so that a paste reaches ryfile and other applications
            self.ctx.copy_text(paths.iter().map(|p| fsx::file_uri(p)).collect::<Vec<_>>().join("\n"));
        }
        self.cut_set = if cut { paths.iter().cloned().collect() } else { HashSet::new() };
        let n = paths.len();
        self.clip = Some(Clip { paths, cut });
        let what = plural(n, "item", "items");
        self.toast(if cut { trf("Cut {}", &[&what]) } else { trf("Copied {}", &[&what]) }, false);
    }

    pub fn copy_paths_text(&mut self) {
        let paths = self.pane().targets();
        if paths.is_empty() {
            return;
        }
        let text = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
        crate::clip::copy_text(&self.ctx, text);
        self.toast(trf("Copied {} as text", &[&plural(paths.len(), "path", "paths")]), false);
    }

    /// "Copy network path" (\\server\share\…) or "Copy smb:// address" of the targets.
    pub fn copy_network_paths(&mut self, url: bool) {
        let paths = self.pane().targets();
        let list: Vec<String> = paths.iter().filter_map(|p| if url { crate::tools::netpath::smb_url(p) } else { crate::tools::netpath::unc(p) }).collect();
        if list.is_empty() {
            return;
        }
        let text = list.join("\n");
        crate::clip::copy_text(&self.ctx, text);
        self.toast(trf("Copied {} as text", &[&plural(list.len(), "address", "addresses")]), false);
    }

    pub fn paste(&mut self, into: Option<PathBuf>, verify: bool) {
        self.paste_text(into, verify, None)
    }

    /// `text`: what the system clipboard holds as text (X11 file managers put the URIs there).
    pub fn paste_text(&mut self, into: Option<PathBuf>, verify: bool, text: Option<String>) {
        let Some(dest) = into.or_else(|| self.pane().dir().map(Path::to_path_buf)) else { return };
        // what another application put on the clipboard wins over an older copy of ours
        let mut clip = self.clip.clone();
        let files = crate::clip::files();
        // an image another application copied (a screenshot) becomes a file, its name asked
        if files.is_none()
            && let Some((bytes, ext)) = crate::clip::image()
            && self.spent_image != Some(image_key(&bytes))
        {
            self.paste_image(dest, bytes, ext);
            return;
        }
        if let Some((paths, cut)) = files {
            let ours = clip.as_ref().map(|c| c.paths == paths).unwrap_or(false);
            // a cut already pasted, or one cancelled with Esc, is not pasted again
            let spent = self.spent_clip.as_ref() == Some(&paths);
            if !ours && !spent {
                clip = Some(Clip { paths, cut });
            }
        }
        // X11 file managers put the files on the clipboard as file:// URIs in the text;
        // a plain path copied from a terminal is text, not files
        if let Some(t) = text {
            let lines: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
            if !lines.is_empty() && lines.iter().all(|l| l.starts_with("file://")) {
                let paths: Vec<PathBuf> = lines.iter().map(|l| fsx::expand_tilde(l)).filter(|p| p.exists()).collect();
                let ours = clip.as_ref().map(|c| c.paths == paths).unwrap_or(false);
                if paths.len() == lines.len() && !ours && self.spent_clip.as_ref() != Some(&paths) {
                    clip = Some(Clip { paths, cut: false });
                }
            }
        }
        let Some(c) = clip else {
            self.toast(tr("Nothing to paste"), false);
            return;
        };
        let op = if c.cut { Op::Move } else { Op::Copy };
        self.start_job(Spec { op, sources: c.paths.clone(), dest, verify, policy: self.cfg.conflict });
        if c.cut {
            self.spent_clip = Some(c.paths.clone());
            self.clip = None;
            self.cut_set.clear();
        }
    }

    fn paste_image(&mut self, dir: PathBuf, bytes: Vec<u8>, ext: &str) {
        if crate::arcfs::in_archive(&dir) {
            self.toast(crate::arcfs::read_only_text(), false);
            return;
        }
        let stem = tr("Pasted image");
        let name = (1..1000)
            .map(|n| if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({n}).{ext}") })
            .find(|n| crate::vfs::stat(&dir.join(n)).is_err())
            .unwrap_or_else(|| format!("{stem}.{ext}"));
        self.dialog = Dialog::PasteImage { dir, name, fresh: true, bytes };
    }

    pub fn save_image(&mut self, dir: PathBuf, name: String, bytes: &[u8]) {
        let name = name.trim().to_string();
        if name.is_empty() || name.contains('/') {
            self.toast(tr("Not a valid name"), true);
            return;
        }
        let path = dir.join(&name);
        let remote = crate::vfs::is_remote(&path);
        if remote && let Err(e) = crate::conns::valid_name(&name) {
            self.toast(e, true);
            return;
        }
        match crate::vfs::write_new(&path, bytes) {
            Ok(()) => {
                if !remote {
                    self.undo.push(Undo::Created(vec![path.clone()]));
                }
                self.pane_mut().select_after = Some(vec![path]);
                self.reload_remote();
            }
            Err(e) => self.toast(trf("Cannot create “{}”: {}", &[&name, &crate::vfs::describe(&e)]), true),
        }
    }

    pub fn start_job(&mut self, mut spec: Spec) {
        if spec.sources.is_empty() {
            return;
        }
        // an archive is read-only: nothing goes into it, nothing in it changes; what is copied
        // out of one is extracted (rynas's `transfer`)
        let writes = !matches!(spec.op, Op::Trash | Op::Delete);
        if writes && crate::arcfs::in_archive(&spec.dest) {
            self.toast(crate::arcfs::read_only_text(), false);
            return;
        }
        if spec.sources.iter().any(|p| crate::arcfs::inside(p)) {
            match spec.op {
                Op::Copy | Op::Move => {
                    let root = |p: &PathBuf| crate::arcfs::archive_of(p).filter(|(_, inner)| !inner.is_empty()).map(|(r, _)| r);
                    let first = root(&spec.sources[0]);
                    if first.is_none() || spec.sources.iter().any(|p| root(p) != first) {
                        self.toast(tr("The items come out of one archive at a time"), true);
                        return;
                    }
                    spec.op = Op::ExtractMembers;
                    spec.verify = false;
                    // encrypted items: the password first
                    if let Some(archive) = first.filter(|a| crate::arcfs::wants_password(a)) {
                        self.dialog = Dialog::ArchivePassword { archive, password: String::new(), wrong: false, fresh: true, then: AfterPassword::Job(spec) };
                        return;
                    }
                }
                _ => {
                    self.toast(crate::arcfs::read_only_text(), false);
                    return;
                }
            }
        }
        let interactive = matches!(spec.op, Op::Copy | Op::Move | Op::Compress { .. } | Op::Extract { .. } | Op::ExtractMembers);
        let job = self.jobs.start(spec, self.limit);
        if interactive {
            // the detail window opens only for something big; the drawer shows the rest
            let _ = job;
        }
    }

    // ---- file actions ----

    pub fn trash_selection(&mut self, forever: bool) {
        let paths = self.pane().targets();
        if paths.is_empty() || self.read_only_here() {
            return;
        }
        if self.pane().loc == Loc::Trash {
            self.dialog = Dialog::ConfirmDelete { paths };
            return;
        }
        // a server has no trash: deleting there is for good, and always asked
        if forever && self.cfg.confirm_delete || paths.iter().any(|p| crate::vfs::is_remote(p)) {
            self.dialog = Dialog::ConfirmDelete { paths };
        } else if forever {
            self.delete_confirmed(paths);
        } else {
            self.start_job(Spec { op: Op::Trash, sources: paths, dest: PathBuf::new(), verify: false, policy: Conflict::Ask });
        }
    }

    pub fn delete_confirmed(&mut self, paths: Vec<PathBuf>) {
        if self.pane().loc == Loc::Trash {
            let entries = self.pane().target_entries();
            let mut err = None;
            for e in entries.iter().filter(|e| paths.contains(&e.path)) {
                if let Err(x) = crate::trash::delete_forever(e) {
                    err = Some(x);
                }
            }
            if let Some(e) = err {
                self.toast(e, true);
            }
            self.reload_all();
            return;
        }
        self.start_job(Spec { op: Op::Delete, sources: paths, dest: PathBuf::new(), verify: false, policy: Conflict::Ask });
    }

    pub fn restore_selection(&mut self) {
        let entries = self.pane().target_entries();
        let mut n = 0;
        for e in &entries {
            match crate::trash::restore(e) {
                Ok(_) => n += 1,
                Err(err) => self.toast(format!("{}: {err}", e.name), true),
            }
        }
        if n > 0 {
            self.toast(trf("Restored {}", &[&plural(n, "item", "items")]), false);
        }
        self.reload_all();
    }

    pub fn start_rename(&mut self) {
        if self.pane().loc == Loc::Trash || self.pane().targets().is_empty() || self.read_only_here() {
            return;
        }
        let p = self.pane();
        let entries = p.target_entries();
        if entries.len() > 1 {
            let dir = p.dir().map(Path::to_path_buf).unwrap_or_default();
            // a batch rename works inside one folder
            if entries.iter().all(|e| e.path.parent() == Some(dir.as_path())) {
                self.dialog = Dialog::BatchRename(crate::rename::BatchRename::new(dir, entries));
            } else {
                self.toast(tr("A batch rename works on items of one folder"), true);
            }
            return;
        }
        if let Some(e) = entries.into_iter().next() {
            let pane = self.pane_mut();
            pane.rename = Some(crate::pane::RenameEdit { text: e.name.clone(), path: e.path.clone(), fresh: true });
            pane.rename_commit = None;
        }
    }

    pub fn finish_rename(&mut self, commit: bool) {
        let Some(edit) = self.pane_mut().rename.take() else { return };
        self.pane_mut().rename_commit = None;
        if !commit {
            return;
        }
        let new = edit.text.trim().to_string();
        let old = edit.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if new.is_empty() || new == old {
            return;
        }
        if new.contains('/') || new == "." || new == ".." {
            self.toast(trf("“{}” is not a valid name", &[&new]), true);
            return;
        }
        let to = edit.path.with_file_name(&new);
        // only the case changes: through a parking name (exFAT, FAT, SMB fold case)
        let result = if new.to_lowercase() == old.to_lowercase() {
            let park = edit.path.with_file_name(format!(".{old}.ryfile-ren-{}", std::process::id()));
            crate::vfs::rename(&edit.path, &park).and_then(|_| {
                crate::vfs::rename(&park, &to).inspect_err(|_| {
                    let _ = crate::vfs::rename(&park, &edit.path);
                })
            })
        } else {
            crate::vfs::rename(&edit.path, &to)
        };
        match result {
            Ok(()) => {
                self.pane_mut().renamed(&edit.path, &to);
                self.undo.push(Undo::Renamed(vec![(edit.path.clone(), to.clone())]));
                self.folders_moved(&[(edit.path.clone(), to.clone())]);
                self.thumbs.forget(&edit.path);
                self.pane_mut().select_after = Some(vec![to]);
                self.reload_remote();
            }
            Err(e) => self.toast(trf("Cannot rename: {}", &[&crate::vfs::describe(&e)]), true),
        }
    }

    pub fn new_folder(&mut self, file: bool) {
        let Some(dir) = self.pane().dir().map(Path::to_path_buf) else { return };
        if self.read_only_here() {
            return;
        }
        let name = if file { tr("New file.txt") } else { tr("New folder") };
        let unique = if crate::vfs::is_remote(&dir) {
            // the names on screen tell what is taken
            let taken: HashSet<String> = self.pane().entries.iter().map(|e| e.name.clone()).collect();
            let (stem, ext) = fsx::split_ext(name);
            std::iter::once(name.to_string()).chain((2..).map(|n| format!("{stem} ({n}){ext}"))).find(|c| !taken.contains(c)).unwrap_or_default()
        } else {
            fsx::unique_name(&dir, name).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        };
        self.dialog = Dialog::NewFolder { dir, name: unique, file, fresh: true };
    }

    pub fn create(&mut self, dir: PathBuf, name: String, file: bool) {
        let name = name.trim().to_string();
        if name.is_empty() || name.contains('/') {
            self.toast(tr("Not a valid name"), true);
            return;
        }
        let path = dir.join(&name);
        let remote = crate::vfs::is_remote(&path);
        if remote && let Err(e) = crate::conns::valid_name(&name) {
            self.toast(e, true);
            return;
        }
        let r = if file { crate::vfs::create_file(&path) } else { crate::vfs::mkdir(&path) };
        match r {
            Ok(()) => {
                // undo sends to the trash: none on a server
                if !remote {
                    self.undo.push(Undo::Created(vec![path.clone()]));
                }
                self.pane_mut().select_after = Some(vec![path]);
                self.reload_remote();
            }
            Err(e) => self.toast(trf("Cannot create “{}”: {}", &[&name, &crate::vfs::describe(&e)]), true),
        }
    }

    pub fn compress_selection(&mut self) {
        let paths = self.pane().targets();
        let Some(dir) = self.pane().dir().map(Path::to_path_buf) else { return };
        if paths.is_empty() || self.read_only_here() {
            return;
        }
        let name = if paths.len() == 1 {
            let n = paths[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let stem = if paths[0].is_dir() { n.as_str() } else { fsx::split_ext(&n).0 };
            format!("{stem}.zip")
        } else {
            format!("{}.zip", dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| tr("Archive").into()))
        };
        self.dialog = Dialog::Compress { paths, dir, name, fresh: true, format: Default::default(), level: Default::default() };
    }

    pub fn extract_selection(&mut self, into_folder: bool) {
        let paths: Vec<PathBuf> = self.pane().targets().into_iter().filter(|p| crate::icons::is_archive(&p.to_string_lossy())).collect();
        let Some(dir) = self.pane().dir().map(Path::to_path_buf) else { return };
        if self.read_only_here() {
            return;
        }
        if paths.is_empty() {
            self.toast(tr("Select an archive to extract"), false);
            return;
        }
        self.start_job(Spec { op: Op::Extract { into_folder }, sources: paths, dest: dir, verify: false, policy: Conflict::Ask });
    }

    pub fn send_to_other_pane(&mut self, op: Op, verify: bool) {
        let paths = self.pane().targets();
        // nothing moves out of an archive (F6, Shift+F6): said at once, as for Cut
        if paths.is_empty() || op == Op::Move && self.read_only_here() {
            return;
        }
        match self.other_pane_dir() {
            Some(dest) => self.start_job(Spec { op, sources: paths, dest, verify, policy: self.cfg.conflict }),
            None => {
                let dest = self.pane().dir().map(|p| p.display().to_string()).unwrap_or_default();
                self.dialog = Dialog::CopyTo { op, paths, dest, verify, fresh: true };
            }
        }
    }

    pub fn drop_items(&mut self, target: PathBuf, paths: Vec<PathBuf>, mods: Modifiers) {
        if crate::arcfs::in_archive(&target) {
            self.toast(crate::arcfs::read_only_text(), false);
            return;
        }
        let Some((paths, op)) = self.drop_plan(&target, paths, mods) else { return };
        match op {
            Some(op) => self.start_job(Spec { op, sources: paths, dest: target, verify: false, policy: self.cfg.conflict }),
            None => self.dialog = Dialog::DropMenu { target, paths },
        }
    }

    /// What a drop on a folder does: the files it takes, and whether it copies or moves them
    /// (None: it asks). Nothing when they are there already, or would go inside themselves.
    fn drop_plan(&self, target: &Path, paths: Vec<PathBuf>, mods: Modifiers) -> Option<(Vec<PathBuf>, Option<Op>)> {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p != target && p.parent() != Some(target) || mods.ctrl).collect();
        if paths.is_empty() || paths.iter().any(|p| target.starts_with(p)) {
            return None;
        }
        // from another application: a copy, unless Shift asks for the move
        let op = if mods.alt {
            None
        } else if mods.ctrl {
            Some(Op::Copy)
        } else if mods.shift || !self.dnd.external() && paths.iter().all(|p| same_place(p.parent().unwrap_or(p), target)) {
            Some(Op::Move)
        } else {
            Some(Op::Copy)
        };
        Some((paths, op))
    }

    /// [`App::drop_plan`] in words, for the hint shown while the files are held there.
    pub fn drop_text(&self, target: &Path, paths: &[PathBuf], mods: Modifiers) -> Option<String> {
        if target.as_os_str() == "trash:" {
            return Some(tr("Move to trash").into());
        }
        // a file chooser goes where files from outside are, it copies nothing
        if crate::arcfs::in_archive(target) || self.chooser.is_some() && self.dnd.external() {
            return None;
        }
        let (_, op) = self.drop_plan(target, paths.to_vec(), mods)?;
        let name = crate::dnd::short(&Loc::Dir(target.to_path_buf()).title(), 40);
        Some(match op {
            Some(Op::Move) => trf("Move to “{}”", &[&name]),
            Some(_) => trf("Copy to “{}”", &[&name]),
            None => trf("Copy or move to “{}”", &[&name]),
        })
    }

    /// Whether the folder shown is an archive or inside one, said with rynas's toast.
    pub fn read_only_here(&mut self) -> bool {
        let ro = self.pane().dir().is_some_and(crate::arcfs::in_archive);
        if ro {
            self.toast(crate::arcfs::read_only_text(), false);
        }
        ro
    }

    pub fn toggle_favorite(&mut self, path: PathBuf) {
        if self.is_favorite(&path) {
            self.remove_favorite(&path);
        } else {
            self.cfg.favorites.push(path);
            self.toast(tr("Added to favorites"), false);
            self.cfg.save();
        }
    }

    pub fn do_undo(&mut self) {
        let Some(u) = self.undo.pop() else {
            self.toast(tr("Nothing to undo"), false);
            return;
        };
        let mut errors = 0;
        let what = match u {
            Undo::Renamed(pairs) => {
                let mut back = Vec::new();
                for (from, to) in pairs.iter().rev() {
                    if crate::vfs::rename(to, from).is_err() {
                        errors += 1;
                    } else {
                        back.push((to.clone(), from.clone()));
                    }
                }
                self.folders_moved(&back);
                tr("rename")
            }
            Undo::Moved(pairs) => {
                for (from, to) in pairs.iter().rev() {
                    if let Some(p) = from.parent()
                        && !crate::vfs::is_remote(p)
                    {
                        let _ = std::fs::create_dir_all(p);
                    }
                    if crate::vfs::rename(to, from).is_err() {
                        errors += 1;
                    }
                }
                tr("move")
            }
            Undo::Created(paths) => {
                // what was made goes to the trash, never deleted for good
                for p in &paths {
                    if crate::trash::trash(p).is_err() {
                        errors += 1;
                    }
                }
                tr("creation")
            }
            Undo::Trashed(pairs) => {
                for (trashed, orig) in &pairs {
                    if crate::trash::restore_path(trashed, orig).is_err() {
                        errors += 1;
                    }
                }
                tr("deletion")
            }
        };
        if errors > 0 {
            self.toast(trf("Undo {}: {} could not be undone", &[&what, &plural(errors, "item", "items")]), true);
        } else {
            self.toast(trf("Undone: {}", &[&what]), false);
        }
        self.reload_all();
    }

    /// Drives, their usage, bookmarks and the trash, read every few seconds on a thread:
    /// lsblk, statvfs on a network mount or a stat on an automount never stall the window.
    fn side_refresh(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.side_rx
            && let Ok(info) = rx.try_recv()
        {
            self.devices = info.devices;
            self.usage = info.usage;
            self.bookmarks = info.bookmarks;
            self.fav_ok = info.fav_ok;
            self.trash_empty = info.trash_empty;
            self.side_rx = None;
            self.side_busy = false;
        }
        if self.side_busy || self.devices_at.elapsed() < Duration::from_secs(3) {
            return;
        }
        self.devices_at = Instant::now();
        self.side_busy = true;
        let (tx, rx) = std::sync::mpsc::channel();
        self.side_rx = Some(rx);
        let favorites = self.cfg.favorites.clone();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let devices = crate::devices::list();
            crate::vfs::refresh_devices();
            let mut usage = std::collections::HashMap::new();
            for d in &devices {
                if let Some(m) = &d.mount
                    && !d.network
                    && let Some(u) = fsx::space(m)
                {
                    usage.insert(m.clone(), u);
                }
            }
            // the home folder's drive: the free space in the title of the places
            let home = fsx::home();
            if let Some(u) = fsx::space(&home) {
                usage.insert(home, u);
            }
            let bookmarks = crate::config::gtk_bookmarks();
            let fav_ok = favorites.iter().chain(bookmarks.iter().map(|(p, _)| p)).map(|p| (p.clone(), p.is_dir())).collect();
            let info = SideInfo { devices, usage, bookmarks, fav_ok, trash_empty: crate::trash::is_empty() };
            if tx.send(info).is_ok() {
                c.request_repaint();
            }
        });
    }

    /// Runs `f` on a thread; what it returns comes back to the interface.
    pub fn in_background(&self, f: impl FnOnce() -> Vec<BgDone> + Send + 'static) {
        let tx = self.bg_tx.clone();
        let c = self.ctx.clone();
        std::thread::spawn(move || {
            for d in f() {
                let _ = tx.send(d);
            }
            c.request_repaint();
        });
    }

    /// Closing the window while transfers run asks first.
    fn quit_guard(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.jobs.jobs.iter().any(|j| !j.prog.lock().unwrap().status.finished()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }
        if !self.confirm_quit {
            return;
        }
        let n = self.jobs.jobs.iter().filter(|j| !j.prog.lock().unwrap().status.finished()).count();
        if n == 0 {
            self.confirm_quit = false;
            return;
        }
        let pal = self.pal;
        let modal = crate::widgets::modal(ctx, egui::Id::unique("quit"), &pal, crate::widgets::DLG_W, |ui| {
            use crate::widgets::{Btn, Tone};
            crate::widgets::head(ui, &pal, crate::dialogs::G_ALERT, tr("Transfers are running"), Tone::Danger);
            crate::widgets::body(ui, |ui| {
                crate::widgets::para(ui, &pal, &trf("{} will be cancelled if ryfile closes now.", &[&plural(n, "transfer", "transfers")]))
            });
            let (mut quit, mut keep) = (false, false);
            crate::widgets::foot(
                ui,
                |_| {},
                |ui| {
                    quit = crate::widgets::button(ui, &pal, tr("Quit and cancel"), Btn::Danger).clicked();
                    keep = crate::widgets::button(ui, &pal, tr("Keep running"), Btn::Normal).clicked();
                },
            );
            if quit {
                self.quitting = true;
                self.confirm_quit = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            if keep {
                self.confirm_quit = false;
            }
        });
        if modal.should_close() {
            self.confirm_quit = false;
        }
    }

    /// Reloads the panes showing a server's folder: no watcher tells them of a change.
    pub fn reload_remote(&mut self) {
        let ctx = self.ctx.clone();
        for t in &mut self.tabs {
            for p in &mut t.panes {
                if p.dir().is_some_and(crate::vfs::is_remote) {
                    p.restore_cursor = p.cursor_entry().map(|e| e.path.clone());
                    p.reload(&ctx);
                }
            }
        }
    }

    pub fn reload_all(&mut self) {
        let ctx = self.ctx.clone();
        for t in &mut self.tabs {
            for p in &mut t.panes {
                p.reload(&ctx);
            }
        }
        self.devices_at = Instant::now() - Duration::from_secs(60);
    }

    pub fn toggle_hidden(&mut self) {
        self.cfg.show_hidden = !self.cfg.show_hidden;
        let cfg = self.cfg.clone();
        for t in &mut self.tabs {
            for p in &mut t.panes {
                p.refresh(&cfg);
            }
        }
        self.toast(if self.cfg.show_hidden { tr("Hidden files shown") } else { tr("Hidden files hidden") }, false);
    }

    pub fn space_of(&mut self, path: PathBuf) {
        self.space = Some(Space::start(path, &self.ctx));
    }

    // ---- jobs finishing ----

    fn check_jobs(&mut self) {
        let mut finished = Vec::new();
        for j in &self.jobs.jobs {
            if self.handled_jobs.contains(&j.id) {
                continue;
            }
            let p = j.snapshot();
            // a question waits: its window comes forward, unless another question is shown
            let shown_asks = self.job_window.and_then(|w| self.jobs.jobs.iter().find(|x| x.id == w)).is_some_and(|x| x.prog.lock().unwrap().conflict.is_some());
            if p.conflict.is_some() && self.job_window != Some(j.id) && !shown_asks {
                self.job_window = Some(j.id);
            }
            let big = matches!(j.spec.op, Op::Copy | Op::Move | Op::Compress { .. } | Op::Extract { .. } | Op::ExtractMembers | Op::Sync { .. });
            if big && self.cfg.open_transfer_window && !p.status.finished() && p.elapsed() > 1.0 && self.job_window.is_none() && self.auto_opened.insert(j.id) {
                self.job_window = Some(j.id);
            }
            if p.status.finished() {
                finished.push((j.id, j.title.clone(), j.spec.clone(), p));
            }
        }
        for (id, title, spec, p) in finished {
            self.handled_jobs.insert(id);
            match &spec.op {
                Op::Move if !p.moved.is_empty() => self.undo.push(Undo::Moved(p.moved.clone())),
                // a move to another drive deleted the originals: not undoable
                Op::Copy | Op::Compress { .. } | Op::Extract { .. } | Op::ExtractMembers if !p.created.is_empty() => {
                    self.undo.push(Undo::Created(p.created.clone()))
                }
                Op::Trash if !p.trashed.is_empty() => self.undo.push(Undo::Trashed(p.trashed.clone())),
                _ => {}
            }
            let long = p.elapsed() > 5.0;
            match &p.status {
                // the window asks for the archive's password (rynas's `need_password`)
                jobs::Status::Failed(_) if !p.locked.is_empty() && p.errors.is_empty() => self.job_window = Some(id),
                jobs::Status::Done => {
                    let msg = match &spec.op {
                        Op::Trash => trf("Moved {} to the trash", &[&plural(p.trashed.len(), "item", "items")]),
                        Op::Copy if p.verify_bytes > 0 => tr("Copy completed and verified").into(),
                        Op::Move if p.verify_bytes > 0 => tr("Move completed and verified").into(),
                        Op::Copy => tr("Copy completed").into(),
                        Op::Move => tr("Move completed").into(),
                        Op::Delete => tr("Deleted").into(),
                        Op::Compress { .. } => tr("Archive ready").into(),
                        Op::Extract { .. } | Op::ExtractMembers => tr("Extracted").into(),
                        Op::Sync { .. } => tr("Folders synchronized").into(),
                    };
                    if long && self.cfg.notify && !self.ctx.input(|i| i.focused) {
                        crate::open::notify(&msg, &title);
                    }
                    self.toast(msg, false);
                    if let Some(r) = &p.result_path {
                        self.pane_mut().select_after = Some(vec![r.clone()]);
                    }
                }
                jobs::Status::Failed(_) => {
                    let first =
                        p.errors.first().map(|(path, e)| format!("{}: {e}", path.file_name().unwrap_or_default().to_string_lossy())).unwrap_or_default();
                    self.toast(format!("{title}: {} — {first}", plural(p.errors.len(), "error", "errors")), true);
                    if long && self.cfg.notify {
                        crate::open::notify(tr("Transfer finished with errors"), &title);
                    }
                }
                jobs::Status::Cancelled => self.toast(tr("Cancelled"), false),
                _ => {}
            }
            if matches!(spec.op, Op::Trash | Op::Delete) {
                self.devices_at = Instant::now() - Duration::from_secs(60);
            }
            if spec.sources.iter().chain(std::iter::once(&spec.dest)).any(|p| crate::vfs::is_remote(p)) {
                self.reload_remote();
            }
            // folders that the watcher does not see (another tab's, the trash)
            if self.pane().loc == Loc::Trash {
                let ctx = self.ctx.clone();
                self.pane_mut().reload(&ctx);
            }
        }
    }

    // ---- archive passwords ----

    /// An archive that stopped for its password (browsed, a member opened or shown) asks for
    /// it, unless another dialog is open.
    fn check_asks(&mut self) {
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        if let Some(a) = crate::arcfs::take_ask() {
            self.dialog = Dialog::ArchivePassword { archive: a.archive, password: String::new(), wrong: a.wrong, fresh: true, then: AfterPassword::Retry };
        }
    }

    /// The password typed for `archive`: kept for the session, then what waited for it.
    pub fn archive_password(&mut self, archive: &Path, password: &str, then: AfterPassword) {
        crate::arcfs::set_password(archive, password);
        match then {
            AfterPassword::Job(spec) => {
                let job = self.jobs.start_with(spec, self.limit, Some(password.to_string()));
                let _ = job;
            }
            AfterPassword::Retry => {
                let ctx = self.ctx.clone();
                let inside = |p: &Path| crate::arcfs::archive_of(p).is_some_and(|(a, _)| a == archive);
                for t in &mut self.tabs {
                    for p in &mut t.panes {
                        if p.dir().is_some_and(inside) {
                            p.reload(&ctx);
                        }
                    }
                }
                if let Some(path) = self.preview.as_ref().map(|p| p.path.clone()).filter(|p| inside(p)) {
                    self.preview = Some(Preview::open(path, self.pal.dark, &ctx));
                }
                if let Some((files, app)) = self.pw_open.take() {
                    if files.first().is_some_and(|f| inside(f)) {
                        self.open_remote(files, app);
                    } else {
                        self.pw_open = Some((files, app));
                    }
                }
            }
        }
    }

    // ---- keyboard ----

    fn keys(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        let ctrl = Modifiers::COMMAND;
        let shift = Modifiers::SHIFT;
        let cs = Modifiers::COMMAND | Modifiers::SHIFT;
        let alt = Modifiers::ALT;
        let none = Modifiers::NONE;
        // exact modifiers: egui's consume_key ignores an extra Shift or Alt, so Shift+Down
        // would otherwise be taken by the plain Down
        let k = |m: Modifiers, key: Key| {
            ctx.input_mut(|i| {
                let hit = i
                    .events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { key: kk, pressed: true, modifiers, .. } if *kk == key && modifiers.matches_exact(m)));
                hit && i.consume_key(m, key)
            })
        };
        // clipboard actions and Tab caught before egui: used now or dropped, never later
        let clip_act = self.pending_clip.take();
        let tab_pressed = std::mem::take(&mut self.pending_tab);
        // Ctrl+Tab's list takes the keys while Ctrl is held
        if self.switcher.is_some() {
            if k(ctrl, Key::Tab) || k(ctrl, Key::ArrowDown) {
                self.switch_step(1);
            } else if k(cs, Key::Tab) || k(ctrl, Key::ArrowUp) {
                self.switch_step(-1);
            } else if k(ctrl, Key::Escape) || k(none, Key::Escape) {
                self.switcher = None;
            }
            return;
        }

        if self.ctx_menu.is_some() {
            if k(none, Key::Escape) {
                self.ctx_menu = None;
            }
            return;
        }
        if self.icon_pick.is_some() {
            if k(none, Key::Escape) {
                self.icon_pick = None;
            }
            return;
        }
        if self.about_open {
            if k(none, Key::Escape) {
                self.about_open = false;
            }
            return;
        }
        if !matches!(self.dialog, Dialog::None) || self.space.is_some() || self.tools.open() || self.settings_open || self.confirm_quit {
            // the settings wait for the key of a command: Escape is theirs
            if self.settings_open && crate::settings::capturing(ctx) {
                return;
            }
            if k(none, Key::Escape) {
                self.dialog = Dialog::None;
                self.tools.close();
                if let Some(s) = &self.space {
                    s.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                self.space = None;
                if self.settings_open {
                    self.settings_open = false;
                    self.cfg.save();
                }
                self.confirm_quit = false;
            }
            return;
        }
        if self.preview.is_some() {
            self.preview_keys(ctx, clip_act);
            return;
        }
        // the keys of the main actions, as [keys] has them; the clipboard keys come as
        // clipboard events, each standing for its key
        let keymap = self.cfg.keys.clone();
        let clip_key = match &clip_act {
            Some(ClipAct::Copy) => Some(Key::C),
            Some(ClipAct::Cut) => Some(Key::X),
            Some(ClipAct::Paste(_)) => Some(Key::V),
            None => None,
        }
        .map(|key| KeyboardShortcut::new(ctrl, key));
        let pressed = |sc: KeyboardShortcut| clip_key.is_some_and(|c| usercmd::same(c, sc)) || k(sc.modifiers, sc.logical_key);
        let act = |a: Action| usercmd::shortcut(&keymap, a).is_some_and(pressed);
        // with the rename box or the path field focused only these
        if let Some(c) = self.pane().rename_commit {
            self.finish_rename(c);
        }
        if self.pane().rename.is_some() {
            if k(none, Key::Enter) {
                self.finish_rename(true);
            } else if k(none, Key::Escape) {
                self.finish_rename(false);
            }
            return;
        }
        // a file chooser: Ctrl+Enter answers from anywhere, Escape in the name to save under
        // cancels (the name has the keyboard from the start), and the rest of chooser_keys
        let chooser = self.chooser.is_some();
        if chooser && self.chooser_keys(ctx) {
            return;
        }
        // these work everywhere, even in a text field (a file chooser has no tabs)
        if k(ctrl, Key::T) && !chooser {
            self.new_tab_here();
        }
        if k(cs, Key::T) && !chooser {
            self.reopen_tab();
        }
        if k(ctrl, Key::W) {
            self.close_tab(self.cur);
        }
        // Ctrl+Tab goes by the order of use, Ctrl+PgDn/PgUp along the bar
        if k(ctrl, Key::Tab) && !chooser {
            self.switch_step(1);
        }
        if k(cs, Key::Tab) && !chooser {
            self.switch_step(-1);
        }
        if k(ctrl, Key::PageDown) {
            self.cur = (self.cur + 1) % self.tabs.len();
        }
        if k(ctrl, Key::PageUp) {
            self.cur = (self.cur + self.tabs.len() - 1) % self.tabs.len();
        }
        for (i, key) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9].iter().enumerate() {
            if k(alt, *key) && i < self.tabs.len() {
                self.cur = i;
            }
        }
        if k(ctrl, Key::L) {
            let p = self.pane_mut();
            p.path_edit = Some(p.dir().map(crate::vfs::display).unwrap_or_default());
        }
        if act(Action::DualPane) && !chooser {
            self.toggle_split();
        }
        if act(Action::Sync) && !chooser {
            self.start_sync();
        }
        if k(cs, Key::L) && !chooser {
            self.toggle_lock();
        }
        if k(ctrl, Key::B) {
            self.toggle_sidebar();
        }
        if k(ctrl, Key::I) {
            self.toggle_info();
        }
        if k(ctrl, Key::H) {
            self.toggle_hidden();
        }
        // a file chooser does not write the settings: they are changed in ryfile itself
        if k(ctrl, Key::Comma) && self.chooser.is_none() {
            self.settings_open = true;
        }
        if k(none, Key::F1) {
            self.keys_open = !self.keys_open;
        }
        if k(ctrl, Key::J) {
            self.drawer_open = !self.drawer_open;
        }
        if k(ctrl, Key::Plus) || k(ctrl, Key::Equals) {
            self.cfg.ui_scale = (self.cfg.ui_scale + 0.1).min(2.5);
            self.apply_style();
        }
        if k(ctrl, Key::Minus) {
            self.cfg.ui_scale = (self.cfg.ui_scale - 0.1).max(0.6);
            self.apply_style();
        }
        if k(ctrl, Key::Num0) {
            self.cfg.ui_scale = 1.0;
            self.apply_style();
        }
        if k(cs, Key::F) {
            let ctx2 = ctx.clone();
            let p = self.pane_mut();
            let f = !p.flat;
            p.set_flat(f, &ctx2);
        }
        if k(ctrl | alt, Key::F) {
            self.open_adv_search();
        }
        if act(Action::Filter) {
            let p = self.pane_mut();
            p.filter_open = true;
            p.filter_focus = true;
        }
        if act(Action::Search) {
            let cfg = self.cfg.clone();
            let ctx2 = ctx.clone();
            self.pane_mut().set_sub_mode(true, &cfg, &ctx2);
        }
        if typing {
            if k(none, Key::Escape) {
                let p = self.pane_mut();
                p.path_edit = None;
                if p.sub_mode {
                    // empties the box and puts out the search of the subfolders (SynoFile's)
                    p.set_search(None, ctx);
                } else if p.filter_open {
                    p.filter.clear();
                    p.filter_open = false;
                    let cfg = self.cfg.clone();
                    self.pane_mut().refresh(&cfg);
                }
                ctx.memory_mut(|m| m.request_focus(egui::Id::NULL));
            }
            // arrows move the cursor while the filter is focused; with `]` they walk its folders
            let jumping = matches!(crate::fayt::FilterMode::parse(&self.pane().filter), crate::fayt::FilterMode::Jump(_));
            if jumping && self.pane().filter_open && self.pane().path_edit.is_none() {
                let p = self.pane_mut();
                if k(none, Key::ArrowDown) {
                    p.jump_lit = (p.jump_lit + 1).min(crate::fayt::JUMP_MAX - 1);
                }
                if k(none, Key::ArrowUp) {
                    p.jump_lit = p.jump_lit.saturating_sub(1);
                }
            } else if self.pane().filter_open && self.pane().path_edit.is_none() {
                let c = self.pane().cursor as isize;
                if k(none, Key::ArrowDown) {
                    self.pane_mut().move_cursor(c + 1, false);
                }
                if k(none, Key::ArrowUp) {
                    self.pane_mut().move_cursor(c - 1, false);
                }
            }
            return;
        }
        // letters jump to a name, "/" opens the filter, the vim keys (views.rs)
        let text: String = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Text(t) => Some(t.clone()),
                    _ => None,
                })
                .collect()
        });
        let text: String = text.chars().filter(|c| !c.is_control() && *c != ' ').collect();
        if !text.is_empty() && !ctx.input(|i| i.modifiers.ctrl || i.modifiers.alt) {
            self.typed(&text, ctx);
        }
        // the user's commands first: their keys are theirs
        if !chooser && let Some(i) = self.cfg.commands.iter().position(|c| usercmd::parse_key(&c.key).is_some_and(pressed)) {
            self.run_command(i, true);
        }
        if k(ctrl, Key::Z) {
            self.do_undo();
        }
        if k(ctrl, Key::A) {
            self.pane_mut().select_all();
        }
        if k(cs, Key::I) {
            self.pane_mut().invert_selection();
        }
        if k(cs, Key::C) {
            self.copy_paths_text();
        }
        if act(Action::Copy) {
            self.set_clip(false);
        }
        if act(Action::Cut) {
            self.set_clip(true);
        }
        if k(cs, Key::V) {
            self.paste(None, true);
        }
        if act(Action::Paste) {
            match clip_act {
                Some(ClipAct::Paste(text)) => self.paste_text(None, false, Some(text)),
                _ => self.paste(None, false),
            }
        }
        if k(ctrl, Key::D)
            && let Some(d) = self.pane().dir().map(Path::to_path_buf)
        {
            self.toggle_favorite(d);
        }
        if k(ctrl, Key::R) || (self.tab().panes.len() == 1 && ctx.input(|i| i.modifiers.is_none()) && k(none, Key::F5)) {
            let ctx2 = ctx.clone();
            self.pane_mut().reload(&ctx2);
        }
        if k(cs, Key::N) {
            self.new_folder(false);
        }
        if act(Action::NewFolder) {
            self.new_folder(false);
        }
        if act(Action::NewFile) {
            self.new_folder(true);
        }
        if k(ctrl, Key::E) {
            self.compress_selection();
        }
        for (key, view) in [(Key::Num1, ViewMode::List), (Key::Num2, ViewMode::Grid), (Key::Num3, ViewMode::Columns)] {
            if k(ctrl, key) {
                let cfg = self.cfg.clone();
                let c = ctx.clone();
                self.pane_mut().set_view(view, &cfg, &c);
            }
        }
        // the colour labels (Ctrl+1…3 are the views and Ctrl+0 the interface size)
        let ca = Modifiers::COMMAND | Modifiers::ALT;
        for (i, key) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7].into_iter().enumerate() {
            if k(ca, key) {
                self.toggle_label(i);
            }
        }
        if k(ca, Key::Num0) {
            self.clear_labels();
        }
        if k(shift, Key::F5) {
            self.send_to_other_pane(Op::Copy, true);
        }
        if k(shift, Key::F6) {
            self.send_to_other_pane(Op::Move, true);
        }
        if k(none, Key::F5) {
            self.send_to_other_pane(Op::Copy, false);
        }
        if k(none, Key::F6) {
            self.send_to_other_pane(Op::Move, false);
        }
        if act(Action::Rename) {
            self.start_rename();
        }
        if act(Action::Terminal) {
            self.terminal_here();
        }
        if k(shift, Key::Delete) {
            self.trash_selection(true);
        }
        if act(Action::Delete) {
            self.trash_selection(false);
        }
        if k(cs, Key::D) {
            self.select_differences();
        }
        if tab_pressed && self.tab().panes.len() == 2 {
            let t = self.tab_mut();
            t.focus = 1 - t.focus;
        }
        if k(alt, Key::ArrowLeft) || k(none, Key::BrowserBack) {
            let c = ctx.clone();
            self.pane_mut().go_back(&c);
        }
        if k(alt, Key::ArrowRight) {
            let c = ctx.clone();
            self.pane_mut().go_forward(&c);
        }
        if self.pane().filter_open && !self.pane().filter.is_empty() && k(none, Key::Backspace) {
            // the filter is not focused but shown: Backspace edits it
            let cfg = self.cfg.clone();
            let p = self.pane_mut();
            p.filter.pop();
            if p.sub_mode {
                p.search_due = Some(Instant::now());
            } else {
                if p.filter.is_empty() {
                    p.filter_open = false;
                }
                p.refresh(&cfg);
            }
        } else if k(alt, Key::ArrowUp) || k(none, Key::Backspace) {
            let c = ctx.clone();
            self.pane_mut().go_up(&c);
        }
        if k(alt, Key::Enter) {
            self.cfg.info_panel = true;
        }
        if k(ctrl, Key::Enter)
            && let Some(e) = self.pane().cursor_entry()
            && (e.is_dir_like() || crate::arcfs::browsable(e))
        {
            let p = e.path.clone();
            crate::arcfs::remember(&p);
            self.add_tab(Loc::Dir(p), None);
        }
        if k(none, Key::Enter) {
            self.open_selection();
        }
        if act(Action::QuickLook)
            && let Some(e) = self.pane().cursor_entry()
        {
            let p = e.path.clone();
            self.preview = Some(Preview::open(p, self.pal.dark, ctx));
        }
        if k(none, Key::Insert) || k(ctrl, Key::Space) {
            let p = self.pane_mut();
            p.toggle_cursor();
            let c = p.cursor as isize + 1;
            p.move_cursor(c, false);
        }
        if k(none, Key::Escape) {
            let cfg = self.cfg.clone();
            let ctx2 = ctx.clone();
            let chooser = self.chooser.is_some();
            let p = self.pane_mut();
            if p.search.is_some() || p.flat || p.sub_mode {
                p.set_search(None, &ctx2);
            } else if !p.filter.is_empty() {
                p.filter.clear();
                p.filter_open = false;
                p.refresh(&cfg);
            } else if chooser {
                // a file chooser cancels on an Escape that nothing in it wanted
                self.chooser_cancel();
                return;
            } else {
                p.selected.clear();
            }
            if let Some(c) = self.clip.take()
                && c.cut
            {
                self.spent_clip = Some(c.paths);
            }
            self.cut_set.clear();
        }
        // + and -: not in the middle of a name being typed (letters jump to a name)
        let naming = self.pane().typing_name();
        let ev_plus = !naming && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "+")));
        let ev_minus = !naming && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "-")));
        if ev_plus {
            self.dialog = Dialog::SelectPattern { add: true, pattern: "*".into(), fresh: true };
        }
        if ev_minus {
            self.dialog = Dialog::SelectPattern { add: false, pattern: "*".into(), fresh: true };
        }
        if !naming && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "?"))) {
            self.keys_open = true;
        }
        // cursor movement
        let grid_cols =
            if self.pane().view == ViewMode::Grid { ctx.memory(|m| m.data.get_temp::<usize>(egui::Id::unique("grid-cols"))).unwrap_or(1) as isize } else { 1 };
        let row_h = if self.pane().view == ViewMode::Grid { self.cfg.grid_size + 52.0 } else { crate::pane::row_h(&self.cfg) };
        let page = ((ctx.content_rect().height() - 120.0) / row_h).max(1.0) as isize * grid_cols.max(1);
        let cfg = self.cfg.clone();
        let p = self.pane_mut();
        let c = p.cursor as isize;
        let n = p.visible.len() as isize;
        let moves = [(Key::ArrowDown, grid_cols), (Key::ArrowUp, -grid_cols), (Key::PageDown, page), (Key::PageUp, -page)];
        for (key, d) in moves {
            if k(none, key) {
                p.move_cursor(c + d, false);
            }
            if k(shift, key) {
                p.move_cursor(c + d, true);
            }
        }
        if grid_cols > 1 {
            if k(none, Key::ArrowRight) {
                p.move_cursor(c + 1, false);
            }
            if k(none, Key::ArrowLeft) {
                p.move_cursor(c - 1, false);
            }
            if k(shift, Key::ArrowRight) {
                p.move_cursor(c + 1, true);
            }
            if k(shift, Key::ArrowLeft) {
                p.move_cursor(c - 1, true);
            }
        } else if p.tree_on(&cfg) {
            // list view: right opens the folder in place, left closes it (or goes up)
            if k(none, Key::ArrowRight) {
                p.tree_key(true, &cfg, ctx);
            }
            if k(none, Key::ArrowLeft) && !p.tree_key(false, &cfg, ctx) {
                p.go_up(ctx);
            }
        } else {
            if k(none, Key::ArrowRight)
                && let Some(e) = p.cursor_entry()
                && e.is_dir_like()
            {
                let path = e.path.clone();
                p.go(Loc::Dir(path), ctx);
            }
            if k(none, Key::ArrowLeft) {
                p.go_up(ctx);
            }
        }
        if k(none, Key::Home) {
            p.move_cursor(0, false);
        }
        if k(none, Key::End) {
            p.move_cursor(n - 1, false);
        }
        if k(shift, Key::Home) {
            p.move_cursor(0, true);
        }
        if k(shift, Key::End) {
            p.move_cursor(n - 1, true);
        }
    }

    /// Selects in both panes what the other one lacks or has older (Ctrl+Shift+D).
    pub fn select_differences(&mut self) {
        let t = self.tab_mut();
        if t.panes.len() != 2 {
            return;
        }
        // what the panes show: hidden or filtered items are not picked
        let names = |p: &Pane| -> std::collections::HashMap<String, (i64, u64, bool)> {
            p.visible.iter().map(|&i| &p.entries[i]).map(|e| (e.name.clone(), (e.mtime, e.size, e.is_dir_like()))).collect()
        };
        let (a, b) = (names(&t.panes[0]), names(&t.panes[1]));
        for (i, other) in [(0usize, &b), (1usize, &a)] {
            let p = &mut t.panes[i];
            p.selected.clear();
            let picks: Vec<PathBuf> = p
                .visible
                .iter()
                .map(|&i| &p.entries[i])
                .filter(|e| match other.get(&e.name) {
                    None => true,
                    Some((m, s, d)) => !*d && !e.is_dir_like() && (e.mtime > *m + 2 || (e.mtime - *m).abs() <= 2 && e.size != *s),
                })
                .map(|e| e.path.clone())
                .collect();
            p.selected.extend(picks);
        }
    }

    fn save_session(&mut self) {
        let now = self.snapshot("", false);
        self.cfg.session = now.tabs;
        self.cfg.session_current = now.current;
        self.cfg.view = self.pane().view;
        self.cfg.sort = self.pane().sort;
        self.cfg.ascending = self.pane().ascending;
        self.cfg.save();
    }

    /// The open tabs as a layout named `name`; `views`: with each pane's view and sort and
    /// the pane with the keyboard (the session's tabs take the settings').
    fn snapshot(&self, name: &str, views: bool) -> Layout {
        let place = |p: &Pane| p.dir().map(Path::to_path_buf).unwrap_or_else(fsx::home);
        let tabs = self
            .tabs
            .iter()
            .map(|t| SessionTab {
                left: place(&t.panes[0]),
                right: t.panes.get(1).map(place),
                pinned: t.pinned,
                focus: if views { t.focus } else { 0 },
                views: if views { t.panes.iter().map(|p| PaneView { view: p.view, sort: p.sort, ascending: p.ascending }).collect() } else { Vec::new() },
                lock: t.lock,
            })
            .collect();
        Layout { name: name.to_string(), current: self.cur, tabs }
    }

    /// Keeps the open tabs as the layout `name` (in place of one with that name).
    pub fn save_layout(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() || self.chooser.is_some() {
            return;
        }
        let layout = self.snapshot(name, true);
        self.cfg.put_layout(layout);
        self.cfg.save();
        self.toast(trf("Layout “{}” saved", &[&name]), false);
    }

    /// Opens a layout's tabs in place of the open ones, which "Reopen previous tabs" brings
    /// back. Folders gone open the home folder; those on a server connect again.
    pub fn open_layout(&mut self, layout: Layout) {
        if self.chooser.is_some() || layout.tabs.is_empty() {
            return;
        }
        self.cfg.layout_before = Some(self.snapshot("", true));
        self.tabs.clear();
        self.mru.clear();
        self.switcher = None;
        for t in &layout.tabs {
            let locs =
                std::iter::once(&t.left).chain(t.right.as_ref()).enumerate().map(|(i, p)| (Loc::Dir(layout_place(p)), t.views.get(i).copied())).collect();
            self.push_tab(locs, t.focus, t.pinned);
            self.tab_mut().lock = t.lock;
        }
        self.cur = layout.current.min(self.tabs.len() - 1);
        self.pinned_first();
        self.cfg.save();
    }

    /// The tabs open before the last layout: the ones open now take their place there.
    pub fn reopen_before_layout(&mut self) {
        if let Some(l) = self.cfg.layout_before.take() {
            self.open_layout(l);
        }
    }

    pub fn rename_layout(&mut self, old: &str, name: &str) {
        if self.cfg.rename_layout(old, name.trim()) {
            self.cfg.save();
        }
    }

    pub fn delete_layout(&mut self, name: &str) {
        self.cfg.layouts.retain(|l| l.name != name);
        self.cfg.save();
    }

    /// Ctrl+Tab (`step` 1) and Ctrl+Shift+Tab (-1): the list of the tabs, last used first,
    /// opened on the one used before (or the least recent), else the next row.
    fn switch_step(&mut self, step: isize) {
        if self.tabs.len() < 2 {
            return;
        }
        let ids: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        let sw = self.switcher.get_or_insert_with(|| Switcher { order: mru_order(&self.mru, &ids), sel: 0 });
        sw.sel = (sw.sel as isize + step).rem_euclid(sw.order.len() as isize) as usize;
    }

    /// Ctrl let go: the tab highlighted in the list is shown. Otherwise the tab shown goes
    /// first in the order of use.
    fn switcher_done(&mut self, ctx: &egui::Context) {
        if let Some(sw) = &self.switcher {
            if ctx.input(|i| i.modifiers.ctrl) {
                return;
            }
            let id = sw.order.get(sw.sel).copied();
            self.switcher = None;
            if let Some(i) = self.tabs.iter().position(|t| Some(t.id) == id) {
                self.cur = i;
            }
        }
        if let Some(t) = self.tabs.get(self.cur)
            && self.mru.first() != Some(&t.id)
        {
            mru_touch(&mut self.mru, t.id);
        }
    }

    fn handle_events(&mut self, tab: usize, side: usize, events: Vec<Event>, mods: Modifiers) {
        for ev in events {
            match ev {
                Event::Focus => {
                    self.tabs[tab].focus = side;
                }
                Event::ColWidths(widths) => {
                    self.cfg.col_widths.extend(widths.into_iter().map(|(k, w)| (k.to_string(), w)));
                }
                Event::ColReset(key) => {
                    self.cfg.col_widths.remove(key);
                    self.cfg.save();
                }
                Event::ColDone => self.cfg.save(),
                Event::ColToggle(key) => {
                    let c = &mut self.cfg;
                    let on = match key {
                        "perms" => &mut c.col_perms,
                        "owner" => &mut c.col_owner,
                        "size" => &mut c.col_size,
                        "kind" => &mut c.col_kind,
                        "created" => &mut c.col_created,
                        "accessed" => &mut c.col_accessed,
                        "dims" => &mut c.col_dims,
                        "duration" => &mut c.col_duration,
                        "git" => &mut c.col_git,
                        _ => &mut c.col_modified,
                    };
                    *on = !*on;
                    self.cfg.save();
                }
                Event::Group(by) => {
                    let cfg = self.cfg.clone();
                    self.tabs[tab].panes[side].set_group(by, &cfg);
                }
                Event::Open(p) => {
                    self.tabs[tab].focus = side;
                    self.open_path(&p);
                }
                Event::Preview(p) => {
                    // the preview walks the list it was opened from
                    self.tabs[tab].focus = side;
                    let pane = &mut self.tabs[tab].panes[side];
                    if let Some(i) = pane.visible.iter().position(|&i| pane.entries[i].path == p) {
                        pane.cursor = i;
                    }
                    self.preview = Some(Preview::open(p, self.pal.dark, &self.ctx));
                }
                Event::Context(target) => {
                    self.tabs[tab].focus = side;
                    let pos = self.ctx.input(|i| i.pointer.interact_pos()).unwrap_or_default();
                    self.ctx_menu = Some(CtxMenu { pos, target, opened: Instant::now() });
                }
                Event::Drop { target, paths } => self.drop_items(target, paths, mods),
            }
        }
    }

    fn external_drops(&mut self, ctx: &egui::Context) {
        // Wayland (dnd.rs): the place under the pointer takes them, but in a file chooser
        if self.dnd.external_drop()
            && self.chooser.is_some()
            && let Some(p) = egui::DragAndDrop::take_payload::<crate::pane::DragPayload>(ctx)
        {
            self.chooser_drop(p.paths.clone());
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if dropped.is_empty() {
            return;
        }
        // a file chooser goes where the files are: nothing is copied into a dialog
        if self.chooser.is_some() {
            self.chooser_drop(dropped);
            return;
        }
        // the pane under the pointer, not the focused one
        let pos = ctx.input(|i| i.pointer.hover_pos());
        let side = pos.and_then(|p| self.pane_rects.iter().find(|(_, r)| r.contains(p)).map(|(s, _)| *s)).unwrap_or(self.tab().focus);
        let side = side.min(self.tab().panes.len() - 1);
        match self.tab().panes[side].dir().map(Path::to_path_buf) {
            Some(dir) => {
                let mods = ctx.input(|i| i.modifiers);
                let op = if mods.shift { Op::Move } else { Op::Copy };
                self.start_job(Spec { op, sources: dropped, dest: dir, verify: false, policy: self.cfg.conflict });
            }
            None => self.toast(tr("Drop the files on a folder, not on the trash"), true),
        }
    }
}

/// "1 item", "3 items": the count and the noun, translated (`one` and `many` are English).
pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", fsx::human_count(n as u64), tr(if n == 1 { one } else { many }))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let cfg = self.cfg.clone();
        for t in &mut self.tabs {
            for p in &mut t.panes {
                p.poll(&cfg, &ctx);
            }
        }
        self.thumbs.poll();
        if let Some(p) = &mut self.preview {
            p.poll(&ctx);
        }
        if let Some(s) = &mut self.space {
            s.poll();
        }
        // the application closed its request: the dialog goes, unanswered
        if self.chooser.as_ref().is_some_and(|c| c.closed_by_caller()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // the size and folder the dialog's memory keeps for the application
        if let Some(c) = &self.chooser {
            c.session.shared.note_window(&ctx, self.pane().dir());
        }
        // folders another `ryfile` handed over: new tabs, and the window to the front
        for req in crate::instance::take() {
            if req.paths.is_empty() {
                self.add_tab(Loc::Dir(fsx::home()), None);
            }
            for p in req.paths {
                if p.is_dir() {
                    self.add_tab(Loc::Dir(p), None);
                } else {
                    let dir = p.parent().map(Path::to_path_buf).unwrap_or_else(fsx::home);
                    self.add_tab(Loc::Dir(dir), None);
                    self.tab_mut().pane_mut().select_after = Some(vec![p]);
                }
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if ctx.cumulative_frame_nr() < 3 {
            crate::trace(&format!("frame {}", ctx.cumulative_frame_nr()));
        }
        self.remember_views();
        self.info.poll();
        self.check_jobs();
        self.check_asks();
        self.side_refresh(&ctx);
        while let Ok(done) = self.bg_rx.try_recv() {
            match done {
                BgDone::Toast(t, e) => self.toast(t, e),
                BgDone::Navigate(p) => self.navigate(Loc::Dir(p)),
                BgDone::NewTab(p) => self.add_tab(Loc::Dir(p), None),
                BgDone::Edit(p, bytes, ro) => match crate::editor::Editor::new(p, bytes, ro, self.pal.dark) {
                    Ok(e) => self.editor = Some(e),
                    Err(e) => self.toast(e, true),
                },
                BgDone::Reload => {
                    self.reload_all();
                    self.devices_at = Instant::now() - Duration::from_secs(60);
                }
                BgDone::OpenAfterPassword(files, app) => self.pw_open = Some((files, app)),
                BgDone::Follow(f) => self.followed(f),
            }
        }
        // the editor takes the whole window while it is open
        if let Some(ed) = &mut self.editor {
            let pal = self.pal;
            let title = format!("{} — ryfile", ed.path.file_name().unwrap_or_default().to_string_lossy());
            if title != self.last_title {
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
                self.last_title = title;
            }
            ed.draw(ui, &pal);
            if ed.closed {
                let saved = ed.saved_once;
                let path = ed.path.clone();
                self.editor = None;
                if saved {
                    self.thumbs.forget(&path);
                    self.reload_remote();
                }
            }
            return;
        }
        self.external_drops(&ctx);
        self.keys(&ctx);
        self.switcher_done(&ctx);

        // a file chooser's window has the application's title, no tabs, and its own bar
        // along the bottom in place of the status bar
        let title = match &self.chooser {
            Some(c) => c.title(),
            None => format!("{} — ryfile", self.pane().title()),
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }

        if self.chooser.is_some() {
            self.draw_chooser_bar(ui);
        } else {
            self.draw_tabbar(ui);
            self.draw_statusbar(ui);
        }
        // a narrow window keeps the files and their path bar usable: the info panel leaves
        // first, then the sidebar, as long as the window is too narrow for them (as
        // Nautilus's); the settings stay as they are
        let width = ui.available_width();
        let (side_w, info_w) = (self.cfg.sidebar.then_some(self.cfg.sidebar_width), self.cfg.info_panel.then_some(self.info_width));
        if width - side_w.unwrap_or(0.0) - info_w.unwrap_or(0.0) >= PANE_MIN {
            self.info_first = None;
        }
        let (sidebar, info) = narrow_panels(width, side_w, info_w, self.info_first);
        self.panels_shown = (sidebar, info);
        if sidebar {
            self.draw_sidebar(ui);
        }
        if info {
            self.draw_info(ui);
        } else {
            // a hidden panel plays nothing
            self.info.player = None;
        }
        let mods = ctx.input(|i| i.modifiers);
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(self.pal.surface)).show(ui, |ui| {
            let cur = self.cur;
            let n = self.tabs[cur].panes.len();
            let rect = ui.available_rect_before_wrap();
            let mut all_events = Vec::new();
            for side in 0..n {
                // a pane's own dual-pane button may have closed the right pane in this frame
                if side >= self.tabs[cur].panes.len() {
                    break;
                }
                let r = if n == 1 {
                    rect
                } else {
                    let w = rect.width() * self.split_ratio;
                    if side == 0 {
                        egui::Rect::from_min_max(rect.min, egui::pos2(rect.left() + w - 1.0, rect.bottom()))
                    } else {
                        egui::Rect::from_min_max(egui::pos2(rect.left() + w + 1.0, rect.top()), rect.max)
                    }
                };
                if side == 0 {
                    self.pane_rects.clear();
                }
                self.pane_rects.push((side, r));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(("pane", cur, side)).layout(egui::Layout::top_down(egui::Align::Min)));
                child.set_clip_rect(r);
                let focused = self.tabs[cur].focus == side;
                let events = self.draw_pane(&mut child, cur, side, focused && n > 1 || n == 1);
                all_events.push((side, events));
            }
            if n == 2 {
                let x = rect.left() + rect.width() * self.split_ratio;
                let line = egui::Rect::from_min_max(egui::pos2(x - 3.0, rect.top()), egui::pos2(x + 3.0, rect.bottom()));
                let resp = ui.interact(line, ui.scope_id().with("split"), egui::Sense::drag());
                ui.painter().line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(1.0, self.pal.border));
                if resp.hovered() || resp.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if resp.dragged() {
                    self.split_ratio = ((self.split_ratio * rect.width() + resp.drag_delta().x) / rect.width()).clamp(0.2, 0.8);
                }
                if resp.double_clicked() {
                    self.split_ratio = 0.5;
                }
            }
            for (side, events) in all_events {
                if side >= self.tabs[cur].panes.len() {
                    continue;
                }
                self.handle_events(cur, side, events, mods);
            }
        });
        self.follow_moves();
        self.draw_context_menu(&ctx);
        self.draw_icon_pick(&ctx);
        self.draw_dialogs(&ctx);
        if let Some(a) = &mut self.assoc {
            let pal = self.pal;
            a.draw(&ctx, &pal);
            if !a.open {
                self.assoc = None;
            }
        }
        self.draw_preview(&ctx);
        self.draw_space(&ctx);
        self.draw_tools(&ctx);
        self.draw_transfers(&ctx);
        self.draw_settings(&ctx);
        self.draw_toasts(&ctx);
        self.draw_switcher(&ctx);
        self.draw_drop_hint(&ctx);
        // a rename box left in another pane is confirmed too
        for t in 0..self.tabs.len() {
            for s in 0..self.tabs[t].panes.len() {
                if let Some(c) = self.tabs[t].panes[s].rename_commit {
                    let (ct, cf) = (self.cur, self.tabs[t].focus);
                    self.cur = t;
                    self.tabs[t].focus = s;
                    self.finish_rename(c);
                    self.cur = ct;
                    self.tabs[t].focus = cf;
                }
            }
        }
        self.quit_guard(&ctx);
        // dropped from another application on a pane that is no folder
        if self.dnd.external_drop()
            && egui::DragAndDrop::has_payload_of_type::<crate::pane::DragPayload>(&ctx)
            && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| self.pane_rects.iter().any(|(_, r)| r.contains(p)))
            && self.pane().dir().is_none()
        {
            self.toast(tr("Drop the files on a folder, not on the trash"), true);
        }
        let (pal, entries) = (&self.pal, self.tabs[self.cur].panes.iter().flat_map(|p| &p.entries));
        let label = |paths: &[PathBuf]| {
            let e = paths.first().and_then(|f| entries.clone().find(|e| &e.path == f));
            let icon = e.map(|e| (crate::icons::glyph(e), crate::icons::icon_color(e, pal.tint(crate::icons::tint(e)), pal)));
            let text = match paths {
                [one] => crate::dnd::short(&one.file_name().unwrap_or_default().to_string_lossy(), 32),
                _ => plural(paths.len(), "item", "items"),
            };
            crate::dnd::Label { icon, text, color: pal.text, fill: pal.surface2, border: pal.accent }
        };
        if let Err(e) = self.dnd.leave(&ctx, label) {
            self.toast(e, true);
        }
        if self.dnd.take_failed() {
            self.toast(tr("The files on the server cannot be handed to other applications"), true);
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.dnd.feed(ctx, raw);
        // Wayland: the clipboard keys come as plain keys (see main.rs); made the clipboard
        // events egui and the code below expect, the paste with the clipboard's text
        if crate::clip::wayland() {
            for e in raw.events.iter_mut() {
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = e
                    && modifiers.command_only()
                {
                    match key {
                        Key::C => *e = egui::Event::Copy,
                        Key::X => *e = egui::Event::Cut,
                        // an empty text still says "paste": the files on the clipboard are read later
                        Key::V => *e = egui::Event::Paste(crate::clip::text().unwrap_or_default()),
                        _ => {}
                    }
                }
            }
        }
        // the path field's completion keeps Tab and, with its list of names shown, the arrows
        // (egui would move the keyboard with them)
        if let Some((frame, true, list)) = ctx.data(|d| d.get_temp::<(u64, bool, bool)>(crate::ui::path_state_id()))
            && frame + 2 >= ctx.cumulative_frame_nr()
        {
            let mut keys: Vec<Key> = Vec::new();
            raw.events.retain(|e| match e {
                egui::Event::Key { key, pressed, modifiers, .. }
                    if modifiers.is_none() && (*key == Key::Tab || list && matches!(key, Key::ArrowUp | Key::ArrowDown)) =>
                {
                    if *pressed {
                        keys.push(*key);
                    }
                    false
                }
                _ => true,
            });
            if !keys.is_empty() {
                ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<Key>>(crate::ui::path_keys_id()).extend(keys));
            }
        }
        // dialogs and text fields keep Tab and the clipboard keys for themselves
        if self.editor.is_some()
            || ctx.egui_wants_keyboard_input()
            || !matches!(self.dialog, Dialog::None)
            || self.settings_open
            || self.confirm_quit
            || self.ctx_menu.is_some()
            || self.icon_pick.is_some()
        {
            return;
        }
        // egui-winit turns Ctrl+C/X/V into clipboard events: outside a text field they
        // are the file manager's
        raw.events.retain(|e| match e {
            egui::Event::Key { key: Key::Tab, pressed, modifiers, .. } if !modifiers.ctrl => {
                if *pressed {
                    self.pending_tab = true;
                }
                false
            }
            egui::Event::Copy => {
                self.pending_clip = Some(ClipAct::Copy);
                false
            }
            egui::Event::Cut => {
                self.pending_clip = Some(ClipAct::Cut);
                false
            }
            egui::Event::Paste(text) => {
                self.pending_clip = Some(ClipAct::Paste(text.clone()));
                false
            }
            _ => true,
        });
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(self.pal.surface).to_array()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.chooser.is_none() {
            crate::instance::set_window(None);
            self.save_session();
        }
        for j in &self.jobs.jobs {
            j.cancel();
        }
    }
}

/// Where a layout's pane opens: its folder; on a server, the folder as it is while the
/// connection is still there (it connects as the folder loads); the home folder otherwise.
fn layout_place(p: &Path) -> PathBuf {
    if let Some((id, parts)) = crate::vfs::split(p) {
        if crate::vfs::connection(&id).is_none() {
            return fsx::home();
        }
        if let Some(i) = parts.iter().position(|x| crate::arcfs::format(x).is_some()) {
            crate::arcfs::remember(&crate::conns::join(&id, &parts[..=i]));
        }
        return p.to_path_buf();
    }
    if p.is_dir() {
        return p.to_path_buf();
    }
    match crate::arcfs::locate(p) {
        Some((root, _)) => {
            crate::arcfs::remember(&root);
            p.to_path_buf()
        }
        None => fsx::home(),
    }
}

/// `id` first in the order of use.
fn mru_touch(mru: &mut Vec<u64>, id: u64) {
    mru.retain(|&x| x != id);
    mru.insert(0, id);
}

/// The tabs `ids` (in the bar's order) last used first; those not used yet follow in the
/// bar's order.
fn mru_order(mru: &[u64], ids: &[u64]) -> Vec<u64> {
    let mut out: Vec<u64> = mru.iter().copied().filter(|x| ids.contains(x)).collect();
    let rest: Vec<u64> = ids.iter().copied().filter(|x| !out.contains(x)).collect();
    out.extend(rest);
    out
}

/// Whether a drop between two folders is a move: the same drive, or the same server.
fn same_place(a: &Path, b: &Path) -> bool {
    match (crate::vfs::split(a), crate::vfs::split(b)) {
        (Some((x, _)), Some((y, _))) => x == y,
        (None, None) => fsx::same_fs(a, b),
        _ => false,
    }
}

/// The path of a file on an SMB share mounted on this computer (cifs, gvfs, autofs's /smb).
pub fn mounted(f: &Path) -> Option<PathBuf> {
    let (id, parts) = crate::vfs::split(f)?;
    let c = crate::vfs::connection(&id)?;
    if c.kind != crate::conns::Kind::Smb || parts.len() < 2 {
        return None;
    }
    let mut local = crate::open::smb_local(&c.host, &parts[0])?;
    local.extend(&parts[1..]);
    local.exists().then_some(local)
}

/// A file on a server opened where it is, as Dolphin does: on an SMB share mounted on this
/// computer (cifs, gvfs, autofs's /smb) its path there, whatever it is; sound and video
/// played over the network (stream.rs); anything else from its path through the FUSE bridge
/// (an application saving it saves it on the server). None: it has to be fetched first.
fn direct(f: &Path, play: bool) -> Option<PathBuf> {
    if crate::arcfs::inside(f) {
        return None;
    }
    let (id, _) = crate::vfs::split(f)?;
    let c = crate::vfs::connection(&id)?;
    if let Some(local) = mounted(f) {
        return Some(local);
    }
    if play
        && c.kind != crate::conns::Kind::Mtp
        && crate::stream::streams(f)
        && let Ok(url) = crate::stream::serve(f)
    {
        return Some(PathBuf::from(url));
    }
    crate::bridge::local(f).filter(|p| p.exists())
}

/// The room the files need: the toolbar's buttons and a path that can still be read.
const PANE_MIN: f32 = 420.0;

/// Which side panels are drawn in a window `width` wide, given those turned on and their
/// widths: when the files would have less than [`PANE_MIN`], the panel asked for last stays
/// (`info_first`), else the info panel goes first, then the sidebar.
fn narrow_panels(width: f32, sidebar: Option<f32>, info: Option<f32>, info_first: Option<bool>) -> (bool, bool) {
    let side_w = sidebar.unwrap_or(0.0);
    if width - side_w - info.unwrap_or(0.0) >= PANE_MIN {
        return (sidebar.is_some(), info.is_some());
    }
    match info_first {
        Some(true) if info.is_some() => (false, true),
        Some(false) if sidebar.is_some() => (true, false),
        _ => {
            let show_side = sidebar.is_some_and(|s| width - s >= PANE_MIN);
            (show_side, sidebar.is_none() && info.is_some_and(|i| width - i >= PANE_MIN))
        }
    }
}

impl App {
    /// The info panel's button and Ctrl+I: one left out for a narrow window is brought
    /// back (the sidebar makes room), else turned on or off.
    pub fn toggle_info(&mut self) {
        if self.cfg.info_panel && !self.panels_shown.1 {
            self.info_first = Some(true);
        } else {
            self.cfg.info_panel = !self.cfg.info_panel;
            self.info_first = self.cfg.info_panel.then_some(true);
        }
    }

    /// The sidebar's button and Ctrl+B, as [`App::toggle_info`].
    pub fn toggle_sidebar(&mut self) {
        if self.cfg.sidebar && !self.panels_shown.0 {
            self.info_first = Some(false);
        } else {
            self.cfg.sidebar = !self.cfg.sidebar;
            self.info_first = self.cfg.sidebar.then_some(false);
        }
    }
}

/// Tells one clipboard image from another.
fn image_key(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod narrow_tests {
    use super::narrow_panels;

    #[test]
    fn panels_leave_in_order() {
        // room for all
        assert_eq!(narrow_panels(1200.0, Some(230.0), Some(290.0), None), (true, true));
        // the info panel leaves first
        assert_eq!(narrow_panels(800.0, Some(230.0), Some(290.0), None), (true, false));
        // then the sidebar
        assert_eq!(narrow_panels(600.0, Some(230.0), Some(290.0), None), (false, false));
        // without a sidebar the info panel has its room
        assert_eq!(narrow_panels(800.0, None, Some(290.0), None), (false, true));
        // turned off stays off
        assert_eq!(narrow_panels(1200.0, None, None, None), (false, false));
        // the panel asked for last stays, the other one makes room
        assert_eq!(narrow_panels(800.0, Some(230.0), Some(290.0), Some(true)), (false, true));
        assert_eq!(narrow_panels(600.0, Some(230.0), Some(290.0), Some(false)), (true, false));
    }
}

#[cfg(test)]
mod mru_tests {
    use super::{mru_order, mru_touch};

    #[test]
    fn tabs_in_the_order_of_use() {
        let mut mru = Vec::new();
        for id in [1, 2, 3, 2, 4] {
            mru_touch(&mut mru, id);
        }
        assert_eq!(mru, [4, 2, 3, 1]);
        // the bar holds 1..=5: tab 3 was closed, 5 never shown
        assert_eq!(mru_order(&mru, &[1, 2, 4, 5]), [4, 2, 1, 5]);
        // Ctrl+Tab lands on the one used before: a second Ctrl+Tab goes back
        let first = mru_order(&mru, &[1, 2, 4, 5])[1];
        mru_touch(&mut mru, first);
        assert_eq!(mru_order(&mru, &[1, 2, 4, 5])[1], 4);
        assert_eq!(mru_order(&[], &[7, 8]), [7, 8]);
    }
}
