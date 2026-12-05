//! A file chooser's window (chooser.rs): a ryfile window with one pane and no tabs, and a
//! bar along the bottom with the name to save under, the application's filters, Cancel and
//! the button that answers. A double click or Enter on a file picks it (saving: takes its
//! name), on a folder goes into it; Ctrl+Enter answers from anywhere; Escape or closing the
//! window cancels. Saving over a file asks first.

use std::path::{Path, PathBuf};

use crate::app::{App, Dialog};
use crate::chooser::{self, Mode, Session};
use crate::egui::{self, Stroke, Vec2};
use crate::i18n::{tr, trf};
use crate::pane::Loc;
use crate::widgets::{self, Btn};

/// The name field's id: the keys look at whether it has the keyboard.
pub fn name_id() -> egui::Id {
    egui::Id::unique("chooser-name")
}

/// A dialog window's title: the application's, or the mode's own words.
pub fn title_of(r: &chooser::Request) -> String {
    if !r.title.trim().is_empty() {
        return r.title.clone();
    }
    match (r.mode, r.directory) {
        (Mode::Open, false) => tr("Open file").into(),
        (Mode::Open, true) => tr("Choose a folder").into(),
        (Mode::Save, _) => tr("Save file").into(),
        (Mode::SaveFiles, _) => tr("Save files").into(),
    }
}

/// The dialog's state between frames.
pub struct Chooser {
    pub session: Session,
    /// the name to save under, as typed
    pub name: String,
    /// the name takes the keyboard on the next frame, selected up to its extension
    pub fresh: bool,
}

impl Chooser {
    pub fn new(session: Session) -> Self {
        let fresh = session.req.mode == Mode::Save;
        Chooser { name: session.req.name.clone(), fresh, session }
    }

    /// Where the window opens: the folder asked for, or the file to save over selected there.
    pub fn start(&self) -> PathBuf {
        let r = &self.session.req;
        let file = r.folder.join(&r.name);
        if r.mode == Mode::Save && !r.name.is_empty() && file.is_file() { file } else { r.folder.clone() }
    }

    pub fn title(&self) -> String {
        title_of(&self.session.req)
    }

    /// The answering button's label: the application's, or the mode's own word.
    fn accept_label(&self) -> String {
        let r = &self.session.req;
        if !r.accept_label.trim().is_empty() {
            return r.accept_label.clone();
        }
        match (r.mode, r.directory) {
            (Mode::Open, false) => tr("Open").into(),
            (Mode::Open, true) => tr("Choose").into(),
            _ => tr("Save").into(),
        }
    }

    pub fn closed_by_caller(&self) -> bool {
        self.session.shared.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl App {
    fn chooser_mode(&self) -> Option<Mode> {
        self.chooser.as_ref().map(|c| c.session.req.mode)
    }

    /// The panes list what the filter in use lets through (and only folders when a folder is
    /// to be chosen).
    pub fn chooser_filter_changed(&mut self) {
        let Some(c) = &self.chooser else { return };
        let req = c.session.req.clone();
        let only: crate::pane::Only = std::sync::Arc::new(move |name, dir| req.shows(name, dir));
        let cfg = self.cfg.clone();
        for t in &mut self.tabs {
            for p in &mut t.panes {
                p.only = Some(only.clone());
                // a folder still being read is filtered when it comes (a refresh now would
                // drop the file to select in it)
                if !p.loading {
                    p.refresh(&cfg);
                }
            }
        }
    }

    /// The dialog goes unanswered: the application hears it was cancelled.
    pub fn chooser_cancel(&mut self) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// The dialog's answer, and the window closes.
    pub fn chooser_finish(&mut self, paths: Vec<PathBuf>) {
        if let Some(c) = &self.chooser {
            *c.session.shared.answer.lock().unwrap() = Some((paths, c.session.req.filter));
        }
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// What is picked in the pane, as paths the application can open: the selection, or the
    /// item under the cursor (a folder to choose only when it is selected).
    fn chooser_picked(&self) -> Vec<PathBuf> {
        let p = self.pane();
        let directory = self.chooser.as_ref().is_some_and(|c| c.session.req.directory);
        if directory && p.selected.is_empty() {
            return Vec::new();
        }
        p.targets().iter().filter_map(|t| chooser::local(t)).collect()
    }

    /// The answer button, Ctrl+Enter, the name's Enter.
    pub fn chooser_accept(&mut self) {
        let picked = self.chooser_picked();
        self.chooser_accept_with(picked);
    }

    fn chooser_accept_with(&mut self, picked: Vec<PathBuf>) {
        let Some(c) = &self.chooser else { return };
        let mode = c.session.req.mode;
        let typed = c.name.clone();
        let folder = self.pane().dir().and_then(chooser::local);
        let paths = match c.session.req.answer(folder.as_deref(), &picked, &typed) {
            Ok(p) => p,
            Err(e) => {
                self.toast(e, true);
                return;
            }
        };
        if paths.is_empty() {
            // nothing to answer with yet: a folder typed as the name is gone into, a folder
            // under the cursor is opened, an empty name asks for one
            if mode == Mode::Save {
                let target = folder.as_deref().and_then(|f| chooser::save_target(f, &typed));
                match target {
                    Some(t) if t.is_dir() => {
                        self.navigate(Loc::Dir(t));
                        if let Some(c) = &mut self.chooser {
                            c.name.clear();
                            c.fresh = true;
                        }
                    }
                    Some(t) => {
                        let parent = t.parent().map(Path::to_path_buf).unwrap_or_default();
                        self.toast(trf("{} does not exist", &[&parent.display()]), true);
                    }
                    None => {
                        if let Some(c) = &mut self.chooser {
                            c.fresh = true;
                        }
                    }
                }
            } else if let Some(e) = self.pane().cursor_entry().filter(|e| e.is_dir_like()) {
                let p = e.path.clone();
                self.navigate(Loc::Dir(p));
            }
            return;
        }
        if mode == Mode::Open {
            self.chooser_finish(paths);
            return;
        }
        // the application names the files SaveFiles writes: a folder of one of those names
        // cannot be replaced, the files have to go somewhere else
        if let Some(d) = paths.iter().find(|p| p.is_dir()) {
            let name = d.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.toast(trf("A folder here is already called {}", &[&name]), true);
            return;
        }
        // a link that leads nowhere counts too: saving would write where it leads
        let existing: Vec<PathBuf> = paths.iter().filter(|p| p.symlink_metadata().is_ok()).cloned().collect();
        if existing.is_empty() {
            self.chooser_finish(paths);
        } else {
            self.dialog = Dialog::ConfirmReplace { paths, existing };
        }
    }

    /// A double click, or the context menu's Open: a folder is gone into; a file is the
    /// answer when opening (first of the selection it is part of), the name when saving.
    pub fn chooser_open(&mut self, path: &Path) {
        let known = self.pane().entries.iter().find(|e| e.path == path).map(|e| e.is_dir_like());
        let is_dir = known.unwrap_or_else(|| !crate::vfs::is_remote(path) && path.is_dir());
        if is_dir {
            self.navigate(Loc::Dir(path.to_path_buf()));
            return;
        }
        match self.chooser_mode() {
            Some(Mode::Open) => {
                let Some(local) = chooser::local(path) else {
                    self.toast(tr("Choose a file on this computer"), true);
                    return;
                };
                let mut picked = self.chooser_picked();
                if picked.contains(&local) {
                    picked.retain(|p| *p != local);
                } else {
                    picked.clear();
                }
                picked.insert(0, local);
                self.chooser_accept_with(picked);
            }
            Some(Mode::Save) => {
                if let Some(c) = &mut self.chooser {
                    c.name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    c.fresh = true;
                }
            }
            _ => {}
        }
    }

    /// Enter in the pane.
    pub fn chooser_open_selection(&mut self) {
        let targets = self.pane().targets();
        if targets.len() == 1 {
            self.chooser_open(&targets[0]);
        } else if !targets.is_empty() {
            self.chooser_accept();
        }
    }

    /// The bar along the bottom (in place of the status bar): the name to save under, the
    /// application's filters, Cancel and the answer, as tall as the tab bar of a ryfile window.
    pub fn draw_chooser_bar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let Some(c) = &self.chooser else { return };
        let naming = c.session.req.mode == Mode::Save;
        let accept_label = c.accept_label();
        let filters: Vec<String> = c.session.req.filters.iter().map(|f| f.name.clone()).collect();
        let mut filter = c.session.req.filter.unwrap_or(0);
        let (mut accept, mut cancel, mut filter_changed) = (false, false, false);
        egui::Panel::bottom("chooser-bar").exact_size(56.0).frame(egui::Frame::NONE.fill(pal.surface).inner_margin(egui::Margin::symmetric(12, 0))).show(
            ui,
            |ui| {
                let full = ui.max_rect().expand2(Vec2::new(12.0, 0.0));
                ui.painter().hline(full.x_range(), full.top() + 0.5, Stroke::new(1.0, pal.border));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    accept = widgets::button(ui, &pal, &accept_label, Btn::Primary).clicked();
                    cancel = widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked();
                    if !filters.is_empty() {
                        ui.add_space(4.0);
                        let opts: Vec<(usize, &str)> = filters.iter().enumerate().map(|(i, n)| (i, n.as_str())).collect();
                        let w = if naming { 200.0 } else { 260.0 };
                        filter_changed = widgets::select(ui, &pal, "chooser-filter", &mut filter, &opts, w);
                        crate::widgets::glyph(ui.painter(), ui.cursor().right_center() - Vec2::new(12.0, 0.0), 16.0, "@filter", pal.muted);
                        ui.add_space(26.0);
                    }
                    if naming && let Some(c) = &mut self.chooser {
                        let id = name_id();
                        let edit = egui::TextEdit::singleline(&mut c.name).id(id).hint_text(widgets::placeholder(&pal, tr("Name")));
                        let r = widgets::input(ui, &pal, edit, 0.0);
                        if c.fresh {
                            c.fresh = false;
                            r.request_focus();
                            let end = crate::fsx::split_ext(&c.name).0.chars().count();
                            let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
                            st.store(ui.ctx(), id);
                        }
                        // the Enter taken here, so that a "Replace?" it brings up does not take
                        // it as its own in the same frame
                        if r.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                            accept = true;
                        }
                    }
                });
            },
        );
        if filter_changed {
            if let Some(c) = &mut self.chooser {
                c.session.req.filter = Some(filter);
            }
            self.chooser_filter_changed();
        }
        if cancel {
            self.chooser_cancel();
        } else if accept {
            self.chooser_accept();
        }
    }
}
