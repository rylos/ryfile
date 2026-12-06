//! A file chooser's window (chooser.rs): a ryfile window with one pane and no tabs, and a
//! bar along the bottom with the name to save under, the application's filters, Cancel and
//! the button that answers; above them, when the application asks, its choices (an
//! encoding, a check box) and Open's "Open read-only". A double click or Enter on a file
//! picks it (saving: takes its name), on a folder goes into it; Ctrl+Enter answers from
//! anywhere; Escape or closing the window cancels. Saving over a file asks first.
//!
//! Also: the files used lately as a Recent place (recent.rs), to which the files answered
//! with are added; `/` or `~` typed in the pane types a path (with completion, see
//! pathcomplete.rs); files dropped on the window are gone to; Alt+N puts the keyboard in
//! the name; Ctrl+Shift+N makes a folder; a filter chosen while saving changes the name's
//! extension to the filter's.

use std::path::{Path, PathBuf};

use crate::app::{App, Dialog};
use crate::chooser::{self, Mode, Session};
use crate::egui::{self, FontId, Stroke, Vec2};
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

/// The extension a filter gives a name: its first rule when that is a plain `*.ext` glob
/// (GTK's case-insensitive `*.[pP][nN][gG]` too), with the dot; None for "All files", a
/// MIME type or a glob of more than that.
pub fn filter_ext(f: &chooser::Filter) -> Option<String> {
    let (kind, pattern) = f.rules.first()?;
    let rest = pattern.strip_prefix("*.").filter(|_| *kind == 0)?;
    let mut ext = String::new();
    let mut it = rest.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            // a class of the two cases of one letter: [pP]
            '[' => {
                let a = it.next()?;
                let b = it.next()?;
                if it.next()? != ']' || a.to_lowercase().ne(b.to_lowercase()) {
                    return None;
                }
                ext.extend(a.to_lowercase());
            }
            c if c.is_alphanumeric() || "_-+.".contains(c) => ext.push(c),
            _ => return None,
        }
    }
    (!ext.is_empty() && !ext.ends_with('.')).then(|| format!(".{ext}"))
}

/// A name with its extension changed to `ext` (added when it has none); an empty name, or
/// one that the new filter lets through already, stays as it is.
pub fn with_ext(name: &str, f: &chooser::Filter) -> String {
    let Some(ext) = filter_ext(f) else { return name.to_string() };
    if name.trim().is_empty() || f.matches(name) {
        return name.to_string();
    }
    let (stem, _) = crate::fsx::split_ext(name);
    format!("{stem}{ext}")
}

/// A name pasted or typed on one line: line breaks and tabs out.
fn one_line(name: &str) -> Option<String> {
    name.contains(['\n', '\r', '\t']).then(|| name.chars().filter(|c| !matches!(c, '\n' | '\r' | '\t')).collect())
}

/// The dialog's state between frames.
pub struct Chooser {
    pub session: Session,
    /// the name to save under, as typed
    pub name: String,
    /// the name takes the keyboard on the next frame, selected up to its extension
    pub fresh: bool,
    /// directory mode: the files of the folder are listed too, greyed and not choosable
    pub grey_files: bool,
    /// the one file selected at the last frame, and whether the pointer clicked in the
    /// pane then: a selection changed by a click names the file to save (an automatic one,
    /// a folder read again, leaves the name alone)
    seen: Option<PathBuf>,
    clicked: bool,
}

impl Chooser {
    pub fn new(session: Session) -> Self {
        let fresh = session.req.mode == Mode::Save;
        Chooser { name: session.req.name.clone(), fresh, grey_files: false, seen: None, clicked: false, session }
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
            (Mode::Open, true) => tr("Select folder").into(),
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

    fn chooser_directory(&self) -> bool {
        self.chooser.as_ref().is_some_and(|c| c.session.req.directory)
    }

    /// Whether the sidebar offers the files used lately: a dialog that opens files or saves
    /// one (where a recent file gives its folder and name).
    pub fn chooser_recent(&self) -> bool {
        self.chooser.as_ref().is_some_and(|c| matches!(c.session.req.mode, Mode::Open | Mode::Save) && !c.session.req.directory)
    }

    /// The panes list what the filter in use lets through (and only folders when a folder is
    /// to be chosen, with the files greyed when asked).
    pub fn chooser_filter_changed(&mut self) {
        let Some(c) = &self.chooser else { return };
        let req = c.session.req.clone();
        let grey = c.grey_files && req.directory;
        let only: crate::pane::Only = std::sync::Arc::new(move |name, dir| req.shows(name, dir) || grey && !dir);
        let cfg = self.cfg.clone();
        for t in &mut self.tabs {
            for p in &mut t.panes {
                p.set_only(Some(only.clone()));
                // a folder still being read is filtered when it comes (a refresh now would
                // drop the file to select in it)
                if !p.loading {
                    p.refresh(&cfg);
                }
            }
        }
    }

    /// Directory mode: the files of the folder shown greyed, or not at all.
    pub fn chooser_greyed(&self) -> Option<std::collections::HashSet<PathBuf>> {
        if !self.chooser.as_ref().is_some_and(|c| c.grey_files && c.session.req.directory) {
            return None;
        }
        let p = self.pane();
        Some(p.visible.iter().map(|&i| &p.entries[i]).filter(|e| !e.is_dir_like()).map(|e| e.path.clone()).chain(self.cut_set.iter().cloned()).collect())
    }

    /// The dialog goes unanswered: the application hears it was cancelled.
    pub fn chooser_cancel(&mut self) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// The dialog's answer, and the window closes. The files go into the list of the files
    /// used lately, as the application's (as GTK's own dialog adds them).
    pub fn chooser_finish(&mut self, paths: Vec<PathBuf>) {
        if let Some(c) = &self.chooser {
            *c.session.shared.answer.lock().unwrap() = Some((paths.clone(), c.session.req.filter));
            if !c.session.req.directory
                && let Err(e) = crate::recent::add(&paths, &c.session.req.app_id)
            {
                eprintln!("ryfile: {}: {e}", crate::recent::file().display());
            }
        }
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// What is picked in the pane, as paths the application can open: the selection, or the
    /// item under the cursor (a folder to choose only when it is selected).
    fn chooser_picked(&self) -> Vec<PathBuf> {
        let p = self.pane();
        if self.chooser_directory() && p.selected.is_empty() {
            return Vec::new();
        }
        p.targets().iter().filter_map(|t| chooser::local(t)).collect()
    }

    /// Whether the answering button can be pressed: a name to save under in a folder, a file
    /// (or a folder to go into) to open, a folder to choose.
    fn chooser_can_accept(&self) -> bool {
        let Some(c) = &self.chooser else { return false };
        let p = self.pane();
        let here = p.dir().is_some_and(|d| chooser::local(d).is_some());
        match c.session.req.mode {
            Mode::Save => here && !c.name.trim().is_empty(),
            Mode::SaveFiles => here,
            Mode::Open if c.session.req.directory => here,
            Mode::Open => {
                if p.selected.is_empty() {
                    p.cursor_entry().is_some()
                } else {
                    p.visible.iter().map(|&i| &p.entries[i]).any(|e| p.selected.contains(&e.path))
                }
            }
        }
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
        // a name ending in a slash is somewhere to go: "~/", "../", "Documents/"
        if mode == Mode::Save
            && typed.trim_end().ends_with('/')
            && let Some(f) = folder.as_deref()
        {
            let bare = typed.trim().trim_end_matches('/');
            let dir = if bare.is_empty() { Some(PathBuf::from("/")) } else { chooser::save_target(f, bare) };
            match dir {
                Some(d) if d.is_dir() => {
                    self.navigate(Loc::Dir(d));
                    if let Some(c) = &mut self.chooser {
                        c.name.clear();
                        c.fresh = true;
                    }
                }
                Some(d) => self.toast(trf("{} does not exist", &[&d.display()]), true),
                None => {}
            }
            return;
        }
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

    /// A double click, the context menu's Open, a path typed: a folder is gone into; a file
    /// is the answer when opening (first of the selection it is part of), the name when
    /// saving, shown in its folder when it is somewhere else (a recent file, a path typed).
    pub fn chooser_open(&mut self, path: &Path) {
        let known = self.pane().entries.iter().find(|e| e.path == path).map(|e| e.is_dir_like());
        let is_dir = known.unwrap_or_else(|| !crate::vfs::is_remote(path) && path.is_dir());
        if is_dir {
            self.navigate(Loc::Dir(path.to_path_buf()));
            return;
        }
        // a file greyed in a folder to choose: only there to be seen
        if self.chooser_directory() {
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
                let parent = path.parent().map(Path::to_path_buf);
                if let Some(parent) = parent.filter(|d| self.pane().dir() != Some(d.as_path())) {
                    self.navigate(Loc::Dir(parent));
                    self.pane_mut().select_after = Some(vec![path.to_path_buf()]);
                }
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

    /// Files dropped on the window from another application: a folder is gone into; a file
    /// is shown selected in its folder (with the others dropped from there), and saving
    /// takes its name.
    pub fn chooser_drop(&mut self, paths: Vec<PathBuf>) {
        let Some(first) = paths.first().cloned() else { return };
        if first.is_dir() {
            self.navigate(Loc::Dir(first));
            return;
        }
        let Some(dir) = first.parent().map(Path::to_path_buf) else { return };
        let mut select: Vec<PathBuf> = paths.into_iter().filter(|p| p.parent() == Some(dir.as_path())).collect();
        if !self.chooser.as_ref().is_some_and(|c| c.session.req.multiple) {
            select.truncate(1);
        }
        if self.pane().dir() != Some(dir.as_path()) {
            self.navigate(Loc::Dir(dir));
            self.pane_mut().select_after = Some(select);
        } else {
            let p = self.pane_mut();
            p.selected = select.iter().cloned().collect();
            if let Some(i) = p.visible.iter().position(|&i| p.entries[i].path == first) {
                p.cursor = i;
                p.scroll_to_cursor = true;
            }
        }
        if self.chooser_mode() == Some(Mode::Save)
            && let Some(c) = &mut self.chooser
        {
            c.name = first.file_name().unwrap_or_default().to_string_lossy().into_owned();
            c.fresh = true;
        }
    }

    /// The chooser's keys that work even with the keyboard in the name: Ctrl+Enter answers,
    /// Escape in the name cancels, Ctrl+Shift+N makes a folder, Alt+N goes to the name.
    /// True when one was taken.
    pub fn chooser_keys(&mut self, ctx: &egui::Context) -> bool {
        use egui::{Key, Modifiers};
        let k = |m: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(m, key));
        if k(Modifiers::COMMAND, Key::Enter) {
            self.chooser_accept();
            return true;
        }
        let typing = ctx.egui_wants_keyboard_input();
        if typing && ctx.memory(|m| m.has_focus(name_id())) && k(Modifiers::NONE, Key::Escape) {
            self.chooser_cancel();
            return true;
        }
        if k(Modifiers::COMMAND | Modifiers::SHIFT, Key::N) {
            self.new_folder(false);
            return true;
        }
        if k(Modifiers::ALT, Key::N)
            && let Some(c) = &mut self.chooser
            && c.session.req.mode == Mode::Save
        {
            c.fresh = true;
            return true;
        }
        false
    }

    /// What follows the pane from frame to frame: a folder to choose keeps its greyed files
    /// out of the selection; a file clicked when saving gives its name.
    fn chooser_watch(&mut self, ctx: &egui::Context) {
        let directory = self.chooser_directory();
        let saving = self.chooser_mode() == Some(Mode::Save);
        if directory {
            let p = self.pane_mut();
            let files: Vec<PathBuf> = if p.selected.is_empty() {
                Vec::new()
            } else {
                p.entries.iter().filter(|e| !e.is_dir_like() && p.selected.contains(&e.path)).map(|e| e.path.clone()).collect()
            };
            for f in files {
                p.selected.remove(&f);
            }
        }
        if !saving {
            return;
        }
        let p = self.pane();
        let one = if p.selected.len() == 1 { p.selected.iter().next().cloned() } else { None };
        let one = one.filter(|s| p.entries.iter().any(|e| &e.path == s && !e.is_dir_like()));
        let pointer = ctx.input(|i| i.pointer.primary_clicked().then(|| i.pointer.interact_pos()).flatten());
        let clicked_now = pointer.is_some_and(|pos| self.pane_rects.iter().any(|(_, r)| r.contains(pos)));
        let Some(c) = &mut self.chooser else { return };
        if one != c.seen
            && c.clicked
            && let Some(f) = &one
        {
            c.name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        }
        c.seen = one;
        c.clicked = clicked_now;
    }

    /// The bar along the bottom (in place of the status bar): the application's choices
    /// above, when it has any; then New folder, the name to save under, the application's
    /// filters, Cancel and the answer. On a narrow window the filters narrow first, their
    /// name cut short, so that the buttons stay in sight.
    pub fn draw_chooser_bar(&mut self, ui: &mut egui::Ui) {
        self.chooser_watch(&ui.ctx().clone());
        let pal = self.pal;
        let can_accept = self.chooser_can_accept();
        let can_make = self.pane().dir().is_some_and(|d| !crate::arcfs::in_archive(d));
        let Some(c) = &self.chooser else { return };
        let req = &c.session.req;
        let naming = req.mode == Mode::Save;
        let accept_label = c.accept_label();
        let filters: Vec<String> = req.filters.iter().map(|f| f.name.clone()).collect();
        let mut filter = req.filter.unwrap_or(0);
        let choices = req.choices.clone();
        let read_only_box = req.mode == Mode::Open && !req.directory;
        let directory = req.directory;
        let mut grey = c.grey_files;
        let picks = req.picks.clone();
        let extras = !choices.is_empty() || read_only_box;
        let (mut accept, mut cancel, mut filter_changed, mut make, mut grey_changed) = (false, false, false, false, false);
        egui::Panel::bottom("chooser-bar").min_size(56.0).frame(egui::Frame::NONE.fill(pal.surface).inner_margin(egui::Margin::symmetric(12, 0))).show(
            ui,
            |ui| {
                // laid out in the window's width, not in the panel's: the panel keeps the width its
                // content needed once (the choices on one row), and would never narrow again
                let window = ui.ctx().content_rect();
                let top = ui.max_rect().top();
                ui.painter().hline(window.x_range(), top + 0.5, Stroke::new(1.0, pal.border));
                let inner = egui::Rect::from_min_max(egui::pos2(window.left() + 12.0, top), egui::pos2(window.right() - 12.0, ui.max_rect().bottom()));
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    // the application's choices, wrapped onto more rows when they do not fit
                    if extras {
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(18.0, 6.0);
                            let mut picks = picks.lock().unwrap();
                            for (i, ch) in choices.iter().enumerate() {
                                let Some(value) = picks.values.get_mut(i) else { continue };
                                if ch.options.is_empty() {
                                    let mut on = value == "true";
                                    if widgets::check(ui, &pal, &mut on, &ch.label).changed() {
                                        *value = if on { "true" } else { "false" }.into();
                                    }
                                    continue;
                                }
                                // its label and its drop-down as one piece of the row, of a width known before it is
                                // placed: the row wraps before it, not through it
                                let label_w = if ch.label.is_empty() { 0.0 } else { text_w(ui, &ch.label) + 8.0 };
                                let longest = ch.options.iter().map(|(_, l)| text_w(ui, l)).fold(0.0, f32::max);
                                let select_w = (longest + 48.0).clamp(110.0, 240.0);
                                ui.allocate_ui_with_layout(Vec2::new(label_w + select_w, 34.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    if !ch.label.is_empty() {
                                        ui.label(egui::RichText::new(&ch.label).size(14.0).color(pal.muted));
                                    }
                                    let opts: Vec<(String, &str)> = ch.options.iter().map(|(id, l)| (id.clone(), l.as_str())).collect();
                                    widgets::select(ui, &pal, ("chooser-choice", i), value, &opts, select_w);
                                });
                            }
                            if read_only_box {
                                widgets::check(ui, &pal, &mut picks.read_only, tr("Open read-only"));
                            }
                        });
                    }
                    let row_w = inner.width();
                    ui.allocate_ui_with_layout(Vec2::new(row_w, 56.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_height(56.0);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        make = widgets::icon_btn(ui, &pal, "@folderPlus", tr("New folder (Ctrl+Shift+N)"), can_make, false).clicked();
                        if directory {
                            ui.add_space(8.0);
                            let r = widgets::check(ui, &pal, &mut grey, tr("Show files"));
                            grey_changed = r.on_hover_text(tr("The files of each folder, greyed: only folders can be chosen")).changed();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let tip = trf("{} (Enter, Ctrl+Enter)", &[&accept_label]);
                            accept = widgets::btn(ui, &pal, None, &accept_label, Btn::Primary, can_accept, false).on_hover_text(tip).clicked();
                            cancel = widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).on_hover_text(tr("Cancel (Esc)")).clicked();
                            if !filters.is_empty() {
                                ui.add_space(4.0);
                                let opts: Vec<(usize, &str)> = filters.iter().enumerate().map(|(i, n)| (i, n.as_str())).collect();
                                // as wide as its longest name, within what the name leaves it
                                let longest = filters.iter().map(|n| text_w(ui, n)).fold(0.0, f32::max) + 48.0;
                                let room = ui.available_width() - 34.0 - if naming { 140.0 } else { 0.0 };
                                let w = longest.clamp(140.0, 300.0).min(room).max(90.0);
                                filter_changed = widgets::select(ui, &pal, "chooser-filter", &mut filter, &opts, w);
                                widgets::glyph(ui.painter(), ui.cursor().right_center() - Vec2::new(12.0, 0.0), 16.0, "@filter", pal.muted);
                                ui.add_space(26.0);
                            }
                            if naming && let Some(c) = &mut self.chooser {
                                let id = name_id();
                                let edit = egui::TextEdit::singleline(&mut c.name).id(id).hint_text(widgets::placeholder(&pal, tr("Name")));
                                let r = widgets::input(ui, &pal, edit, 0.0).on_hover_text(tr("Name (Alt+N): a path or ~/ goes to that folder"));
                                if let Some(clean) = one_line(&c.name) {
                                    c.name = clean;
                                }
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
                    });
                });
            },
        );
        if make {
            self.new_folder(false);
        }
        if grey_changed {
            if let Some(c) = &mut self.chooser {
                c.grey_files = grey;
            }
            self.chooser_filter_changed();
        }
        if filter_changed {
            if let Some(c) = &mut self.chooser {
                c.session.req.filter = Some(filter);
                // saving: the name takes the extension of the filter chosen
                if c.session.req.mode == Mode::Save
                    && let Some(f) = c.session.req.filters.get(filter)
                {
                    let renamed = with_ext(&c.name, f);
                    if renamed != c.name {
                        c.name = renamed;
                        c.fresh = true;
                    }
                }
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

/// How wide a text is in the bar's font.
fn text_w(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(14.0), egui::Color32::PLACEHOLDER).size().x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chooser::Filter;

    fn f(rules: &[(u32, &str)]) -> Filter {
        Filter { name: "x".into(), rules: rules.iter().map(|(k, p)| (*k, p.to_string())).collect() }
    }

    #[test]
    fn extensions_of_filters() {
        assert_eq!(filter_ext(&f(&[(0, "*.png")])), Some(".png".into()));
        assert_eq!(filter_ext(&f(&[(0, "*.[pP][nN][gG]")])), Some(".png".into()));
        assert_eq!(filter_ext(&f(&[(0, "*.tar.gz")])), Some(".tar.gz".into()));
        assert_eq!(filter_ext(&f(&[(0, "*")])), None);
        assert_eq!(filter_ext(&f(&[(1, "image/png")])), None);
        assert_eq!(filter_ext(&f(&[(0, "*.jp*g")])), None);
        assert_eq!(filter_ext(&f(&[(0, "*.[ab]")])), None);
        assert_eq!(filter_ext(&f(&[])), None);
    }

    #[test]
    fn names_follow_the_filter() {
        let png = f(&[(0, "*.png")]);
        assert_eq!(with_ext("photo.jpg", &png), "photo.png");
        assert_eq!(with_ext("photo", &png), "photo.png");
        assert_eq!(with_ext("photo.PNG", &png), "photo.PNG");
        assert_eq!(with_ext("", &png), "");
        // jpeg and jpg both pass: the name is kept
        let jpeg = f(&[(0, "*.jpg"), (0, "*.jpeg")]);
        assert_eq!(with_ext("a.jpeg", &jpeg), "a.jpeg");
        assert_eq!(with_ext("a.txt", &f(&[(0, "*")])), "a.txt");
        assert_eq!(with_ext("a.txt", &f(&[(1, "image/png")])), "a.txt");
    }

    #[test]
    fn names_on_one_line() {
        assert_eq!(one_line("a\nb\r\tc"), Some("abc".into()));
        assert_eq!(one_line("plain"), None);
    }
}
