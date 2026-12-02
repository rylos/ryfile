//! The chrome around the panes: tab bar, path bar, status bar, context menu, toasts,
//! preview, space analysis, settings and the keyboard help.

use crate::app::{App, Dialog, plural};
use crate::config::{Conflict, ThemeChoice, ViewMode};
use crate::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use crate::fsx;
use crate::i18n::{tr, trf};
use crate::jobs::Op;
use crate::pane::{DrawCtx, Event, Loc};
use crate::preview::Content;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `a` blended towards `b` by `t`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub fn icon_text(glyph: &str, size: f32, color: Color32) -> RichText {
    RichText::new(glyph).font(FontId::new(size, FontFamily::Name("icons".into()))).color(color)
}

/// A flat button with a line icon (a glyph of the icon font) and a tooltip.
pub fn tool_button(ui: &mut egui::Ui, glyph: &str, tip: &str, enabled: bool, active: bool, pal: &crate::theme::Palette) -> egui::Response {
    let color = if !enabled {
        pal.subtle.gamma_multiply(0.5)
    } else if active {
        pal.accent
    } else {
        pal.muted
    };
    let b = egui::Button::new(icon_text(glyph, 15.0, color)).frame(false).min_size(Vec2::new(26.0, 24.0));
    let r = ui.add_enabled(enabled, b).on_hover_text(tip);
    if r.hovered() && enabled {
        ui.painter().rect_filled(r.rect, CornerRadius::same(5), pal.surface_hover.gamma_multiply(0.6));
        ui.painter().text(r.rect.center(), Align2::CENTER_CENTER, glyph, FontId::new(15.0, FontFamily::Name("icons".into())), color);
    }
    r
}

// Nerd Font glyphs (Material Design and Font Awesome) used by the chrome
pub const G_BACK: &str = "\u{f004d}";
pub const G_FWD: &str = "\u{f0054}";
pub const G_UP: &str = "\u{f005d}";
pub const G_SEARCH: &str = "\u{f0349}";
pub const G_LIST: &str = "\u{f0572}";
pub const G_GRID: &str = "\u{f0570}";
pub const G_FLAT: &str = "\u{f0f59}";
pub const G_SPLIT: &str = "\u{f0bcc}";
pub const G_INFO: &str = "\u{f02fd}";
pub const G_MENU: &str = "\u{f035c}";
pub const G_PLUS: &str = "\u{f0415}";
pub const G_CLOSE: &str = "\u{f0156}";
pub const G_HOME: &str = "\u{f02dc}";
pub const G_TRASH_FULL: &str = "\u{f01b4}";
pub const G_TRASH_EMPTY: &str = "\u{f09e7}";
pub const G_DRIVE: &str = "\u{f02ca}";
pub const G_USB: &str = "\u{f0553}";
pub const G_NET: &str = "\u{f048d}";
pub const G_PHONE: &str = "\u{f011c}";
pub const G_EJECT: &str = "\u{f01ea}";
pub const G_STAR: &str = "\u{f04ce}";
pub const G_ROOT: &str = "\u{f0a0a}";
pub const G_TRANSFER: &str = "\u{f04e1}";
pub const G_SIDEBAR: &str = "\u{f10aa}";

impl App {
    pub fn draw_tabbar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        egui::Panel::top("tabbar").frame(egui::Frame::NONE.fill(pal.surface_nav).inner_margin(egui::Margin::symmetric(6, 4))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if tool_button(ui, G_SIDEBAR, tr("Sidebar (Ctrl+B)"), true, self.cfg.sidebar, &pal).clicked() {
                    self.cfg.sidebar = !self.cfg.sidebar;
                }
                let mut close = None;
                let mut select = None;
                let n = self.tabs.len();
                let avail = ui.available_width() - 120.0;
                let tab_w = (avail / n as f32).clamp(60.0, 220.0);
                for i in 0..n {
                    let title = self.tabs[i].pane().title();
                    let glyph = match &self.tabs[i].pane().loc {
                        Loc::Trash => G_TRASH_FULL,
                        Loc::Dir(p) if p == &fsx::home() => G_HOME,
                        Loc::Dir(p) => crate::icons::folder_glyph(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
                    };
                    let active = i == self.cur;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(tab_w, 26.0), Sense::click());
                    let bg = if active {
                        pal.surface
                    } else if resp.hovered() {
                        pal.surface_hover
                    } else {
                        pal.surface_nav
                    };
                    ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
                    if active {
                        ui.painter()
                            .line_segment([rect.left_bottom() + Vec2::new(6.0, 0.0), rect.right_bottom() - Vec2::new(6.0, 0.0)], Stroke::new(2.0, pal.accent));
                    }
                    let painter = ui.painter_at(rect.shrink2(Vec2::new(4.0, 0.0)));
                    painter.text(
                        rect.left_center() + Vec2::new(14.0, 0.0),
                        Align2::CENTER_CENTER,
                        glyph,
                        FontId::new(14.0, FontFamily::Name("icons".into())),
                        pal.t_blue,
                    );
                    painter.text(
                        rect.left_center() + Vec2::new(26.0, 0.0),
                        Align2::LEFT_CENTER,
                        title,
                        FontId::proportional(13.0),
                        if active { pal.text } else { pal.muted },
                    );
                    let xr = Rect::from_center_size(rect.right_center() - Vec2::new(13.0, 0.0), Vec2::splat(18.0));
                    let xresp = ui.interact(xr, ui.scope_id().with(("tabx", i)), Sense::click());
                    if resp.hovered() || active || xresp.hovered() {
                        if xresp.hovered() {
                            ui.painter().rect_filled(xr, CornerRadius::same(4), pal.surface_hover);
                        }
                        ui.painter().text(xr.center(), Align2::CENTER_CENTER, G_CLOSE, FontId::new(12.0, FontFamily::Name("icons".into())), pal.subtle);
                    }
                    if xresp.clicked() || resp.middle_clicked() {
                        close = Some(i);
                    } else if resp.clicked() {
                        select = Some(i);
                    }
                    if let Some(p) = resp.dnd_release_payload::<crate::pane::DragPayload>()
                        && let Some(d) = self.tabs[i].pane().dir().map(Path::to_path_buf)
                    {
                        let mods = ui.input(|i| i.modifiers);
                        self.drop_items(d, p.paths.clone(), mods);
                    }
                    if resp.dnd_hover_payload::<crate::pane::DragPayload>().is_some() {
                        select = Some(i);
                    }
                    resp.on_hover_text(self.tabs[i].pane().dir().map(|d| d.display().to_string()).unwrap_or_else(|| tr("Trash").into()));
                }
                if tool_button(ui, G_PLUS, tr("New tab (Ctrl+T)"), true, false, &pal).clicked() {
                    self.new_tab_here();
                }
                if let Some(i) = select {
                    self.cur = i;
                }
                if let Some(i) = close {
                    self.close_tab(i);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = tool_button(ui, G_MENU, tr("Menu"), true, false, &pal);
                    egui::Popup::menu(&r).show(|ui| {
                        ui.set_min_width(220.0);
                        if ui.button(tr("Settings…  (Ctrl+,)")).clicked() {
                            self.settings_open = true;
                        }
                        if ui.button(tr("Keyboard shortcuts  (F1)")).clicked() {
                            self.keys_open = true;
                        }
                        ui.separator();
                        if ui.button(if self.cfg.show_hidden { tr("Hide hidden files  (Ctrl+H)") } else { tr("Show hidden files  (Ctrl+H)") }).clicked() {
                            self.toggle_hidden();
                        }
                        if ui.button(if self.tab().panes.len() == 2 { tr("Single pane  (F3)") } else { tr("Dual pane  (F3)") }).clicked() {
                            self.toggle_split();
                        }
                        if ui.button(tr("Transfers  (Ctrl+J)")).clicked() {
                            self.drawer_open = true;
                        }
                        if ui.button(tr("Default applications and file types…")).clicked() {
                            self.assoc = Some(crate::assoc_ui::Assoc::new(ui.ctx()));
                        }
                        ui.separator();
                        if ui.button(tr("About ryfile")).clicked() {
                            self.about_open = true;
                        }
                    });
                    if tool_button(ui, G_INFO, tr("Info panel (Ctrl+I)"), true, self.cfg.info_panel, &pal).clicked() {
                        self.cfg.info_panel = !self.cfg.info_panel;
                    }
                    if tool_button(ui, G_SPLIT, tr("Dual pane (F3)"), true, self.tab().panes.len() == 2, &pal).clicked() {
                        self.toggle_split();
                    }
                });
            });
        });
    }

    pub fn draw_statusbar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        egui::Panel::bottom("status").frame(egui::Frame::NONE.fill(pal.surface_nav).inner_margin(egui::Margin::symmetric(10, 3))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let p = self.pane();
                let free = p.free;
                let total = p.visible.len();
                let mut text = plural(total, "item", "items");
                // only with a selection: a walk over 100k entries per frame otherwise
                if !p.selected.is_empty() {
                    let (n, bytes) = p.selection_summary();
                    text = trf("{} selected of {} · {}", &[&n, &text, &fsx::human(bytes)]);
                }
                if p.loading {
                    ui.spinner();
                }
                ui.label(RichText::new(text).color(pal.muted).size(12.0));
                if let Some(e) = &p.error
                    && !p.visible.is_empty()
                {
                    ui.label(RichText::new(e).color(pal.warn).size(12.0));
                }
                if p.search.is_some() || p.flat {
                    ui.label(RichText::new(tr("Esc to go back to the folder")).color(pal.subtle).size(12.0));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some((free, tot)) = free {
                        let used = 1.0 - free as f32 / tot.max(1) as f32;
                        let (r, _) = ui.allocate_exact_size(Vec2::new(60.0, 6.0), Sense::hover());
                        ui.painter().rect_filled(r, CornerRadius::same(3), pal.bg_sunken);
                        let mut f = r;
                        f.set_width(r.width() * used);
                        ui.painter().rect_filled(f, CornerRadius::same(3), if used > 0.9 { pal.crit } else { pal.accent });
                        ui.label(RichText::new(trf("{} free", &[&fsx::human(free)])).color(pal.subtle).size(12.0));
                    }
                    self.transfer_indicator(ui);
                });
            });
        });
    }

    pub fn draw_pane(&mut self, ui: &mut egui::Ui, tab: usize, side: usize, focused: bool) -> Vec<Event> {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        let mut events = Vec::new();
        // path bar
        let bar = egui::Frame::NONE.fill(pal.surface).inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let p = &mut self.tabs[tab].panes[side];
                if tool_button(ui, G_BACK, tr("Back (Alt+←)"), p.can_back(), false, &pal).clicked() {
                    p.go_back(&ctx);
                    events.push(Event::Focus);
                }
                if tool_button(ui, G_FWD, tr("Forward (Alt+→)"), p.can_forward(), false, &pal).clicked() {
                    p.go_forward(&ctx);
                    events.push(Event::Focus);
                }
                let can_up = matches!(&p.loc, Loc::Dir(d) if d.parent().is_some()) || p.search.is_some() || p.flat;
                if tool_button(ui, G_UP, tr("Up (Alt+↑)"), can_up, false, &pal).clicked() {
                    p.go_up(&ctx);
                    events.push(Event::Focus);
                }
                ui.add_space(4.0);
                let right_w = 150.0 + if p.filter_open { 150.0 } else { 0.0 };
                let crumbs_w = (ui.available_width() - right_w).max(80.0);
                if let Some(text) = &mut p.path_edit {
                    let id = ui.scope_id().with(("path-edit", tab, side));
                    let r = ui.add_sized([crumbs_w, 24.0], egui::TextEdit::singleline(text).id(id).hint_text(tr("Path")));
                    if !r.has_focus() && !r.lost_focus() {
                        r.request_focus();
                        // the whole path selected: typing replaces it
                        if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
                            let n = text.chars().count();
                            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                            st.store(ui.ctx(), id);
                        } else {
                            let mut st = egui::text_edit::TextEditState::default();
                            let n = text.chars().count();
                            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                            st.store(ui.ctx(), id);
                        }
                    }
                    if r.lost_focus() {
                        let go = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let target = fsx::expand_tilde(text);
                        let address = crate::vfs::resolve_address(text);
                        let typed = text.clone();
                        p.path_edit = None;
                        if go && let Some(a) = address {
                            match a {
                                Ok(dir) => p.go(Loc::Dir(dir), &ctx),
                                Err(conn) => {
                                    // a server not saved yet: the form, filled in
                                    let mut f = crate::dialogs::ConnForm::new(None);
                                    f.address = typed.clone();
                                    f.port = if conn.port == 0 { String::new() } else { conn.port.to_string() };
                                    f.conn = crate::conns::Conn { id: String::new(), ..conn };
                                    self.dialog = crate::app::Dialog::Connect(Box::new(f));
                                }
                            }
                        } else if go {
                            if crate::vfs::is_remote(&target) || target.is_dir() {
                                p.go(Loc::Dir(target), &ctx);
                            } else if target.exists() {
                                let parent = target.parent().map(Path::to_path_buf).unwrap_or_else(fsx::home);
                                p.go(Loc::Dir(parent), &ctx);
                                p.select_after = Some(vec![target]);
                            } else {
                                self.toasts.push(crate::app::Toast {
                                    text: trf("{} does not exist", &[&target.display()]),
                                    error: true,
                                    at: std::time::Instant::now(),
                                });
                            }
                        }
                    }
                } else {
                    self.crumbs(ui, tab, side, crumbs_w, &mut events);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let p = &mut self.tabs[tab].panes[side];
                    if tool_button(ui, G_FLAT, tr("Flat view: every file of the subfolders (Ctrl+Shift+F)"), p.loc != Loc::Trash, p.flat, &pal).clicked() {
                        let f = !p.flat;
                        p.set_flat(f, &ctx);
                    }
                    if tool_button(ui, G_GRID, tr("Grid (Ctrl+2)"), true, p.view == ViewMode::Grid, &pal).clicked() {
                        p.view = ViewMode::Grid;
                    }
                    if tool_button(ui, G_LIST, tr("List (Ctrl+1)"), true, p.view == ViewMode::List, &pal).clicked() {
                        p.view = ViewMode::List;
                    }
                    if tool_button(ui, G_SEARCH, tr("Filter (Ctrl+F) · Enter searches the subfolders"), true, p.filter_open, &pal).clicked() {
                        p.filter_open = !p.filter_open;
                        p.filter_focus = p.filter_open;
                        if !p.filter_open {
                            p.filter.clear();
                            let cfg = self.cfg.clone();
                            self.tabs[tab].panes[side].refresh(&cfg);
                        }
                    }
                    let p = &mut self.tabs[tab].panes[side];
                    if p.filter_open {
                        let id = ui.scope_id().with(("filter", tab, side));
                        let r = ui.add_sized([150.0, 24.0], egui::TextEdit::singleline(&mut p.filter).id(id).hint_text(tr("Filter · ⏎ search")));
                        if p.filter_focus {
                            r.request_focus();
                            p.filter_focus = false;
                        }
                        if r.gained_focus() || r.clicked() {
                            events.push(Event::Focus);
                        }
                        if r.changed() {
                            let cfg = self.cfg.clone();
                            p.refresh(&cfg);
                            p.cursor = 0;
                        }
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            let q = p.filter.clone();
                            if !q.trim().is_empty() && p.loc != Loc::Trash {
                                p.set_search(Some(q), &ctx);
                            }
                        }
                    }
                });
            });
        });
        // any click in the path bar (filter, view buttons) makes this pane the focused one
        if ui.input(|i| i.pointer.any_pressed()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| bar.response.rect.contains(p)) {
            events.push(Event::Focus);
        }
        let line = ui.available_rect_before_wrap();
        ui.painter().line_segment(
            [line.left_top(), line.right_top()],
            Stroke::new(1.0, if focused && self.tabs[tab].panes.len() > 1 { pal.accent.gamma_multiply(0.6) } else { pal.border }),
        );
        let mut dc = DrawCtx { cfg: &self.cfg, pal: &self.pal, thumbs: &mut self.thumbs, focused, cut: &self.cut_set };
        let pane = &mut self.tabs[tab].panes[side];
        if pane.view == ViewMode::Grid {
            let cols = pane.grid_columns(ui.available_width(), dc.cfg);
            if focused {
                ctx.memory_mut(|m| m.data.insert_temp(egui::Id::unique("grid-cols"), cols));
            }
        }
        events.extend(pane.draw_body(ui, &mut dc));
        events
    }

    fn crumbs(&mut self, ui: &mut egui::Ui, tab: usize, side: usize, width: f32, events: &mut Vec<Event>) {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        let p = &self.tabs[tab].panes[side];
        let mut parts: Vec<(String, PathBuf)> = Vec::new();
        match &p.loc {
            Loc::Trash => parts.push((tr("Trash").into(), PathBuf::new())),
            Loc::Dir(d) if crate::vfs::is_remote(d) => {
                if let Some((id, rest)) = crate::vfs::split(d) {
                    let mut acc = crate::conns::join(&id, &[]);
                    parts.push((crate::vfs::conn_name(d).unwrap_or_default(), acc.clone()));
                    for s in rest {
                        acc.push(&s);
                        parts.push((s, acc.clone()));
                    }
                }
            }
            Loc::Dir(d) => {
                let home = fsx::home();
                let mut acc = PathBuf::new();
                let (start, rest) = if d.starts_with(&home) { (Some(home.clone()), d.strip_prefix(&home).unwrap().to_path_buf()) } else { (None, d.clone()) };
                if let Some(h) = start {
                    parts.push(("~".into(), h.clone()));
                    acc = h;
                } else {
                    parts.push(("/".into(), PathBuf::from("/")));
                    acc.push("/");
                }
                for c in rest.components() {
                    let s = c.as_os_str().to_string_lossy().into_owned();
                    if s == "/" {
                        continue;
                    }
                    acc.push(&s);
                    parts.push((s, acc.clone()));
                }
            }
        }
        if let Some(q) = &p.search {
            parts.push((format!("🔍 {q}"), PathBuf::new()));
        } else if p.flat {
            parts.push((tr("all files").into(), PathBuf::new()));
        }
        let (rect, bg) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::click());
        ui.painter().rect_filled(rect, CornerRadius::same(6), pal.bg_sunken.gamma_multiply(0.6));
        if bg.clicked() {
            let p = &mut self.tabs[tab].panes[side];
            p.path_edit = Some(p.dir().map(crate::vfs::display).unwrap_or_default());
            events.push(Event::Focus);
            return;
        }
        // from the right: the last crumbs that fit
        let font = FontId::proportional(13.0);
        let widths: Vec<f32> = parts.iter().map(|(s, _)| ui.painter().layout_no_wrap(s.clone(), font.clone(), pal.text).size().x + 14.0).collect();
        let mut first = parts.len();
        let mut used = 8.0;
        while first > 0 && used + widths[first - 1] + 12.0 < width {
            first -= 1;
            used += widths[first] + 10.0;
        }
        let mut x = rect.left() + 6.0;
        if first > 0 {
            ui.painter().text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, "…", font.clone(), pal.subtle);
            x += 14.0;
        }
        let last = parts.len() - 1;
        let mut go = None;
        for (i, (label, path)) in parts.iter().enumerate().skip(first) {
            let w = widths[i];
            let r = Rect::from_min_size(Pos2::new(x, rect.top() + 2.0), Vec2::new(w, 20.0));
            let resp = ui.interact(r, ui.scope_id().with(("crumb", tab, side, i)), Sense::click());
            let drop_ok = !path.as_os_str().is_empty() && resp.dnd_hover_payload::<crate::pane::DragPayload>().is_some();
            if resp.hovered() || drop_ok {
                ui.painter().rect_filled(r, CornerRadius::same(4), if drop_ok { pal.accent.gamma_multiply(0.35) } else { pal.surface_hover });
            }
            let color = if i == last { pal.text } else { pal.t_blue };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, font.clone(), color);
            if resp.clicked() && !path.as_os_str().is_empty() {
                go = Some(path.clone());
            }
            if let Some(pl) = resp.dnd_release_payload::<crate::pane::DragPayload>()
                && !path.as_os_str().is_empty()
            {
                events.push(Event::Drop { target: path.clone(), paths: pl.paths.clone() });
            }
            x += w;
            if i < last {
                ui.painter().text(Pos2::new(x + 1.0, rect.center().y), Align2::CENTER_CENTER, "›", font.clone(), pal.subtle);
                x += 10.0;
            }
        }
        if let Some(path) = go {
            self.tabs[tab].panes[side].go(Loc::Dir(path), &ctx);
            events.push(Event::Focus);
        }
    }

    pub fn draw_context_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = &self.ctx_menu else { return };
        let pos = menu.pos;
        let target = menu.target.clone();
        let opened = menu.opened;
        let pal = self.pal;
        let in_trash = self.pane().loc == Loc::Trash;
        let entries = self.pane().target_entries();
        let single = entries.len() == 1;
        let any_archive = entries.iter().any(|e| crate::icons::is_archive(&e.name));
        let mut close = false;
        let area = egui::Area::new(egui::Id::unique("ctx-menu")).order(egui::Order::Foreground).fixed_pos(pos).constrain(true).show(ctx, |ui| {
            egui::Frame::menu(ui.style()).fill(pal.surface2).corner_radius(CornerRadius::same(10)).stroke(egui::Stroke::new(1.0, pal.border)).inner_margin(egui::Margin::same(5)).show(ui, |ui| {
                ui.set_min_width(270.0);
                ui.set_max_width(300.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                // rynas's menu rows: the row under the pointer filled with the selection
                // colour, red ones for what deletes
                let mut row = |ui: &mut egui::Ui, label: &str, key: &str, danger: bool| -> bool {
                    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width().clamp(270.0, 300.0), 30.0), egui::Sense::click());
                    let hot = r.hovered();
                    if hot {
                        let fill = if danger { pal.crit.gamma_multiply(0.18) } else { pal.sel };
                        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
                    }
                    let fg = if danger { pal.crit } else { pal.text };
                    let icon = menu_icon(label);
                    if !icon.is_empty() {
                        let ic = if danger { pal.crit } else if hot { pal.text } else { pal.muted };
                        ui.painter().text(rect.left_center() + Vec2::new(19.0, 0.0), Align2::CENTER_CENTER, icon, FontId::new(15.0, FontFamily::Name("icons".into())), ic);
                    }
                    // the label stays English for the icon and the colour: translated only here
                    ui.painter().text(rect.left_center() + Vec2::new(36.0, 0.0), Align2::LEFT_CENTER, tr(label), egui::FontId::proportional(14.0), fg);
                    if !key.is_empty() {
                        let kc = if hot { pal.muted } else { pal.subtle };
                        ui.painter().text(rect.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, key, egui::FontId::monospace(11.5), kc);
                    }
                    if r.clicked() {
                        close = true;
                    }
                    r.clicked()
                };
                let mut item = |ui: &mut egui::Ui, label: &str, key: &str| -> bool {
                    let danger = label.starts_with("Delete") || label.starts_with("Move to trash") || label.starts_with("Empty the trash");
                    row(ui, label, key, danger)
                };
                if in_trash {
                    if target.is_some() {
                        if item(ui, "Restore", "") {
                            self.restore_selection();
                        }
                        if item(ui, "Delete permanently", "Del") {
                            let paths = self.pane().targets();
                            self.dialog = Dialog::ConfirmDelete { paths };
                        }
                        ui.separator();
                    }
                    if item(ui, "Empty the trash", "") {
                        self.dialog = Dialog::ConfirmEmptyTrash;
                    }
                    return;
                }
                let remote = self.pane().dir().is_some_and(crate::vfs::is_remote);
                if let Some(t) = &target {
                    let is_dir = if remote { entries.iter().any(|e| &e.path == t && e.is_dir_like()) } else { t.is_dir() };
                    if item(ui, "Open", "Enter") {
                        self.open_selection();
                    }
                    if is_dir && single && item(ui, "Open in new tab", "Ctrl+Enter") {
                        self.add_tab(Loc::Dir(t.clone()), None);
                    }
                    if !is_dir && item(ui, "Open with…", "") {
                        let files = self.pane().targets();
                        self.open_with(files);
                    }
                    if !is_dir && single && item(ui, "Edit", "") {
                        self.edit_file(t.clone());
                    }
                    if item(ui, "Quick preview", "Space") {
                        self.preview = Some(crate::preview::Preview::open(t.clone(), pal.dark, ctx));
                    }
                    ui.separator();
                    if item(ui, "Cut", "Ctrl+X") {
                        self.set_clip(true);
                    }
                    if item(ui, "Copy", "Ctrl+C") {
                        self.set_clip(false);
                    }
                    if is_dir && single && item(ui, "Paste into folder", "") {
                        self.paste(Some(t.clone()), false);
                    }
                    if item(ui, "Copy path", "Ctrl+Shift+C") {
                        self.copy_paths_text();
                    }
                    if crate::tools::netpath::has(t) {
                        if item(ui, "Copy network path", "") {
                            self.copy_network_paths(false);
                        }
                        if item(ui, "Copy smb:// address", "") {
                            self.copy_network_paths(true);
                        }
                    }
                    if self.other_pane_dir().is_some() {
                        if item(ui, "Copy to other pane", "F5") {
                            self.send_to_other_pane(Op::Copy, false);
                        }
                        if item(ui, "Move to other pane", "F6") {
                            self.send_to_other_pane(Op::Move, false);
                        }
                    } else {
                        if item(ui, "Copy to…", "F5") {
                            self.send_to_other_pane(Op::Copy, false);
                        }
                        if item(ui, "Move to…", "F6") {
                            self.send_to_other_pane(Op::Move, false);
                        }
                    }
                    if item(ui, "Copy with verification to…", "Shift+F5") {
                        self.send_to_other_pane(Op::Copy, true);
                    }
                    if item(ui, "Move with verification to…", "Shift+F6") {
                        self.send_to_other_pane(Op::Move, true);
                    }
                    ui.separator();
                    if item(ui, if single { "Rename…" } else { "Rename all…" }, "F2") {
                        self.start_rename();
                    }
                    if !remote && item(ui, "Compress…", "Ctrl+E") {
                        self.compress_selection();
                    }
                    if any_archive && !remote {
                        if item(ui, "Extract here", "") {
                            self.extract_selection(false);
                        }
                        if item(ui, "Extract to folder", "") {
                            self.extract_selection(true);
                        }
                    }
                    ui.separator();
                    if is_dir && single {
                        if item(ui, if self.cfg.favorites.contains(t) { "Remove from favorites" } else { "Add to favorites" }, "") {
                            self.toggle_favorite(t.clone());
                        }
                        if !remote && item(ui, "Analyze space", "") {
                            self.space_of(t.clone());
                        }
                        if item(ui, "Find duplicates…", "") {
                            self.find_duplicates(t.clone());
                        }
                        if !remote
                            && item(ui, "Open terminal here", "")
                            && let Err(e) = crate::open::open_terminal(t, &self.cfg.terminal)
                        {
                            self.toast(e, true);
                        }
                    }
                    if item(ui, "Properties", "Ctrl+I") {
                        self.cfg.info_panel = true;
                    }
                    ui.separator();
                    if !remote && item(ui, "Move to trash", "Del") {
                        self.trash_selection(false);
                    }
                    if item(ui, "Delete permanently", "Shift+Del") {
                        self.trash_selection(true);
                    }
                } else {
                    if item(ui, "New folder…", "F7") {
                        self.new_folder(false);
                    }
                    if item(ui, "New file…", "") {
                        self.new_folder(true);
                    }
                    if item(ui, "Paste", "Ctrl+V") {
                        self.paste(None, false);
                    }
                    if item(ui, "Paste with verification", "Ctrl+Shift+V") {
                        self.paste(None, true);
                    }
                    ui.separator();
                    if item(ui, "Select all", "Ctrl+A") {
                        self.pane_mut().select_all();
                    }
                    if item(ui, "Select by pattern…", "+") {
                        self.dialog = Dialog::SelectPattern { add: true, pattern: "*".into(), fresh: true };
                    }
                    ui.separator();
                    if !remote && item(ui, "Open terminal here", "F4") {
                        self.terminal_here();
                    }
                    if let Some(d) = self.pane().dir().map(Path::to_path_buf) {
                        if !remote && item(ui, "Analyze space", "") {
                            self.space_of(d.clone());
                        }
                        if item(ui, "Find duplicates…", "") {
                            self.find_duplicates(d.clone());
                        }
                        if self.tab().panes.len() == 2 && item(ui, "Synchronize folders…", "") {
                            self.start_sync();
                        }
                        if item(ui, if self.cfg.favorites.contains(&d) { "Remove from favorites" } else { "Add to favorites" }, "Ctrl+D") {
                            self.toggle_favorite(d);
                        }
                    }
                    if item(ui, if self.cfg.show_hidden { "Hide hidden files" } else { "Show hidden files" }, "Ctrl+H") {
                        self.toggle_hidden();
                    }
                    if item(ui, "Reload", "Ctrl+R") {
                        let c = ctx.clone();
                        self.pane_mut().reload(&c);
                    }
                }
            });
        });
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
            && opened.elapsed() > Duration::from_millis(150)
            && !area.response.rect.contains(ctx.input(|i| i.pointer.interact_pos().unwrap_or_default()));
        if close || clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ctx_menu = None;
        }
    }

    pub fn draw_toasts(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_secs(if t.error { 7 } else { 3 }));
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        let pal = self.pal;
        let rect = ctx.content_rect();
        egui::Area::new(egui::Id::unique("toasts")).order(egui::Order::Tooltip).anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -40.0)).show(ctx, |ui| {
            ui.set_max_width(rect.width() * 0.6);
            for t in self.toasts.iter().rev().take(4) {
                egui::Frame::NONE
                    .fill(if t.error { mix(pal.surface2, pal.crit, 0.18) } else { pal.surface2 })
                    .stroke(Stroke::new(1.0, if t.error { pal.crit } else { pal.border }))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(&t.text).color(if t.error { pal.crit } else { pal.text }));
                    });
                ui.add_space(4.0);
            }
        });
    }

    pub fn draw_preview(&mut self, ctx: &egui::Context) {
        let Some(pv) = &mut self.preview else { return };
        let pal = self.pal;
        let screen = ctx.content_rect();
        let mut close = false;
        let name = pv.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        egui::Area::new(egui::Id::unique("preview-shade")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(170));
            if resp.clicked() {
                close = true;
            }
        });
        let win = screen.shrink2(Vec2::new(screen.width() * 0.08, screen.height() * 0.06));
        egui::Area::new(egui::Id::unique("preview")).order(egui::Order::Foreground).fixed_pos(win.min).show(ctx, |ui| {
            egui::Frame::window(ui.style()).fill(pal.surface).show(ui, |ui| {
                ui.set_min_size(win.size() - Vec2::splat(16.0));
                ui.set_max_size(win.size() - Vec2::splat(16.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&name).strong().size(15.0));
                    if let Content::Image { w, h, .. } = &pv.content {
                        ui.label(RichText::new(format!("{w} × {h} · {:.0}%", pv.zoom * 100.0)).color(pal.subtle));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr("Close")).clicked() {
                            close = true;
                        }
                        if ui.button(tr("Open")).clicked() {
                            let _ = crate::open::open_default(std::slice::from_ref(&pv.path));
                        }
                        ui.label(RichText::new(tr("←/→ next · wheel zoom · Space closes")).color(pal.subtle).size(12.0));
                    });
                });
                ui.separator();
                match &pv.content {
                    Content::Loading => {
                        ui.centered_and_justified(|ui| ui.spinner());
                    }
                    Content::Image { tex, .. } => {
                        let avail = ui.available_rect_before_wrap();
                        let resp = ui.allocate_rect(avail, Sense::click_and_drag());
                        let ts = tex.resolution_vec2();
                        let fit = (avail.width() / ts.x).min(avail.height() / ts.y).min(1.0);
                        if pv.fit {
                            pv.zoom = fit;
                        }
                        if resp.hovered() {
                            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                            if scroll != 0.0 {
                                pv.fit = false;
                                pv.zoom = (pv.zoom * (1.0 + scroll * 0.002)).clamp(0.05, 16.0);
                            }
                        }
                        if resp.dragged() {
                            pv.pan += resp.drag_delta();
                            pv.fit = false;
                        }
                        if resp.double_clicked() {
                            pv.fit = !pv.fit;
                            pv.pan = Vec2::ZERO;
                            if !pv.fit {
                                pv.zoom = 1.0;
                            }
                        }
                        let r = Rect::from_center_size(avail.center() + pv.pan, ts * pv.zoom);
                        ui.painter_at(avail).image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    Content::Text { lines, truncated } => {
                        let n = lines.len();
                        let font = FontId::monospace(12.5);
                        let digits = n.to_string().len();
                        egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, 17.0, n, |ui, range| {
                            for i in range {
                                let mut job = egui::text::LayoutJob::default();
                                job.append(
                                    &format!("{:>digits$}  ", i + 1),
                                    0.0,
                                    egui::TextFormat { font_id: font.clone(), color: pal.subtle.gamma_multiply(0.7), ..Default::default() },
                                );
                                for (c, s) in &lines[i] {
                                    let color = if *c == Color32::PLACEHOLDER { pal.text } else { *c };
                                    job.append(s, 0.0, egui::TextFormat { font_id: font.clone(), color, ..Default::default() });
                                }
                                ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 17.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend));
                                });
                            }
                        });
                        if *truncated {
                            ui.label(RichText::new(tr("Only the first megabyte is shown")).color(pal.warn));
                        }
                    }
                    Content::Nothing(s) => {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(s).color(pal.muted));
                        });
                    }
                }
            });
        });
        if close {
            self.preview = None;
        }
    }

    pub fn draw_space(&mut self, ctx: &egui::Context) {
        let Some(sp) = &mut self.space else { return };
        let pal = self.pal;
        let mut open = sp.open;
        let mut action = crate::space::SpaceAction::None;
        egui::Window::new(tr("Space analysis")).id(egui::Id::unique("space-analysis")).open(&mut open).default_size([640.0, 640.0]).collapsible(false).show(ctx, |ui| {
            action = sp.draw(ui, &pal);
        });
        sp.open = open;
        if !open {
            sp.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            self.space = None;
        }
        if let crate::space::SpaceAction::Open(p) = action
            && let Some(parent) = p.parent()
        {
            self.navigate(Loc::Dir(parent.to_path_buf()));
            self.pane_mut().select_after = Some(vec![p]);
        }
    }

    pub fn draw_settings(&mut self, ctx: &egui::Context) {
        if self.about_open {
            let mut open = true;
            egui::Window::new(tr("About ryfile")).id(egui::Id::unique("about")).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.heading(format!("ryfile {}", env!("CARGO_PKG_VERSION")));
                ui.label(tr("A fast file manager for the Linux desktop, in pure Rust."));
                ui.label(tr("The desktop sibling of the rynas file manager."));
                ui.hyperlink("https://github.com/rylos/ryfile");
                ui.label(RichText::new(tr("AGPL-3.0-or-later · icons and colours from eza (MIT)")).color(self.pal.subtle));
            });
            self.about_open = open;
        }
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let mut restyle = false;
        let mut resort = false;
        egui::Window::new(tr("Settings")).id(egui::Id::unique("settings")).open(&mut open).collapsible(false).default_width(420.0).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            let c = &mut self.cfg;
            egui::Grid::new("settings").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
                ui.label(tr("Language"));
                ui.horizontal(|ui| {
                    // each language by its own name, never translated
                    let cur = crate::i18n::Lang::from_code(&c.language);
                    for l in crate::i18n::LANGS {
                        if ui.radio(cur == l, l.name()).clicked() && cur != l {
                            c.language = l.code().into();
                            restyle = true;
                        }
                    }
                });
                ui.end_row();
                ui.label(tr("Theme"));
                ui.horizontal(|ui| {
                    restyle |= ui.radio_value(&mut c.theme, ThemeChoice::Dark, tr("Dark")).changed();
                    restyle |= ui.radio_value(&mut c.theme, ThemeChoice::Light, tr("Light")).changed();
                });
                ui.end_row();
                ui.label(tr("Interface size"));
                restyle |= ui.add(egui::Slider::new(&mut c.ui_scale, 0.6..=2.0).step_by(0.05)).changed();
                ui.end_row();
                ui.label(tr("List"));
                ui.vertical(|ui| {
                    resort |= ui.checkbox(&mut c.folders_first, tr("Folders first")).changed();
                    resort |= ui.checkbox(&mut c.show_hidden, tr("Show hidden files")).changed();
                    resort |= ui.checkbox(&mut c.hidden_last, tr("Hidden files last")).changed();
                    ui.checkbox(&mut c.icons, tr("eza icons"));
                    ui.checkbox(&mut c.colors, tr("eza colours"));
                    ui.checkbox(&mut c.binary_sizes, tr("Binary sizes (KiB, MiB)"));
                    ui.checkbox(&mut c.full_dates, tr("Always full dates"));
                    ui.checkbox(&mut c.single_click, tr("Open folders with a single click"));
                });
                ui.end_row();
                ui.label(tr("Columns"));
                ui.vertical(|ui| {
                    ui.checkbox(&mut c.col_perms, tr("Permissions"));
                    ui.checkbox(&mut c.col_owner, tr("Owner"));
                    ui.checkbox(&mut c.col_size, tr("Size"));
                    ui.checkbox(&mut c.col_kind, tr("Kind"));
                    ui.checkbox(&mut c.col_modified, tr("Modified"));
                });
                ui.end_row();
                ui.label(tr("Grid"));
                ui.vertical(|ui| {
                    ui.add(egui::Slider::new(&mut c.grid_size, 48.0..=256.0).text(tr("tile size")));
                    ui.checkbox(&mut c.thumbnails, tr("Thumbnails (shared freedesktop cache)"));
                });
                ui.end_row();
                ui.label(tr("Transfers"));
                ui.vertical(|ui| {
                    egui::ComboBox::from_id_salt("conflict").selected_text(trf("On conflict: {}", &[&c.conflict.label()])).show_ui(ui, |ui| {
                        for k in [Conflict::Ask, Conflict::Overwrite, Conflict::Skip, Conflict::Rename, Conflict::Newer] {
                            ui.selectable_value(&mut c.conflict, k, k.label());
                        }
                    });
                    ui.checkbox(&mut c.open_transfer_window, tr("Show the transfer window for long copies"));
                    ui.checkbox(&mut c.notify, tr("Desktop notification for long transfers"));
                    ui.checkbox(&mut c.confirm_delete, tr("Ask before deleting permanently"));
                });
                ui.end_row();
                ui.label(tr("Terminal"));
                ui.add(egui::TextEdit::singleline(&mut c.terminal).hint_text(tr("$TERMINAL or the first one found")));
                ui.end_row();
                ui.label(tr("Start"));
                ui.checkbox(&mut c.restore_session, tr("Reopen the tabs of the last session"));
                ui.checkbox(&mut c.stay_in_memory, tr("Stay in memory after the window closes (the next window opens at once)"));
                ui.end_row();
            });
        });
        if restyle {
            self.apply_style();
        }
        if resort {
            let cfg = self.cfg.clone();
            for t in &mut self.tabs {
                for p in &mut t.panes {
                    p.refresh(&cfg);
                }
            }
        }
        if !open {
            self.settings_open = false;
            self.cfg.save();
        }
    }

    pub fn draw_keys(&mut self, ctx: &egui::Context) {
        if !self.keys_open {
            return;
        }
        let mut open = true;
        let pal = self.pal;
        egui::Window::new(tr("Keyboard shortcuts")).id(egui::Id::unique("keyboard-shortcuts")).open(&mut open).collapsible(false).default_width(560.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                for (group, keys) in KEYS {
                    ui.label(RichText::new(tr(group)).strong().color(pal.accent));
                    egui::Grid::new(group).num_columns(2).spacing([20.0, 4.0]).show(ui, |ui| {
                        for (k, what) in *keys {
                            ui.label(RichText::new(*k).monospace().color(pal.t_yellow));
                            ui.label(tr(what));
                            ui.end_row();
                        }
                    });
                    ui.add_space(8.0);
                }
            });
        });
        self.keys_open = open;
    }
}

/// The keyboard help: group titles and descriptions are translated where they are drawn.
pub(crate) const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Navigate",
        &[
            ("Enter", "Open"),
            ("Backspace, Alt+↑, ←", "Parent folder"),
            ("→", "Enter the folder (list)"),
            ("Alt+← / Alt+→", "Back / forward"),
            ("Ctrl+L", "Type a path"),
            ("Type letters", "Filter the folder (fuzzy); Enter searches the subfolders"),
            ("Ctrl+Shift+F", "Flat view: every file of the subfolders"),
            ("Space", "Quick preview"),
            ("Ctrl+1 / Ctrl+2", "List / grid"),
        ],
    ),
    (
        "Tabs and panes",
        &[
            ("Ctrl+T / Ctrl+W", "New tab / close tab"),
            ("Ctrl+Shift+T", "Reopen the closed tab"),
            ("Ctrl+Tab, Alt+1…9", "Next tab, tab number"),
            ("F3", "Dual pane"),
            ("Tab", "The other pane"),
            ("Ctrl+B / Ctrl+I", "Sidebar / info panel"),
        ],
    ),
    (
        "Select",
        &[
            ("Ctrl+A", "Select all"),
            ("Ctrl+Shift+I", "Invert the selection"),
            ("Insert, Ctrl+Space", "Toggle and move down"),
            ("+ / -", "Select / deselect by pattern (*.mkv; *.srt)"),
            ("Ctrl+Shift+D", "Select the differences between the panes"),
        ],
    ),
    (
        "Act",
        &[
            ("Ctrl+C / Ctrl+X / Ctrl+V", "Copy / cut / paste (shared with the other file managers)"),
            ("Ctrl+Shift+V", "Paste with verification"),
            ("F5 / F6", "Copy / move to the other pane"),
            ("Shift+F5 / Shift+F6", "… with verification"),
            ("F2", "Rename; with several items, batch rename"),
            ("F7, Ctrl+Shift+N", "New folder"),
            ("Delete / Shift+Delete", "Move to trash / delete permanently"),
            ("Ctrl+Z", "Undo"),
            ("Ctrl+E", "Compress"),
            ("Ctrl+Shift+C", "Copy the paths as text"),
            ("Ctrl+D", "Add the folder to the favorites"),
            ("F4", "Terminal here"),
            ("Drag", "Move on the same drive, copy to another; Ctrl copies, Shift moves, Alt asks"),
        ],
    ),
    ("Window", &[("Ctrl+J", "Transfers"), ("Ctrl+, ", "Settings"), ("Ctrl+= / Ctrl+- / Ctrl+0", "Interface size"), ("F1, ?", "This help")]),
];

/// The context menu rows and their icons (the glyphs rynas's menus show). The rows are
/// named by their English label, translated only where the row is drawn.
pub(crate) const MENU_ICONS: &[(&str, &str)] = &[
    ("Open", "\u{f0142}"),
    ("Open in new tab", "\u{f0415}"),
    ("Open with…", "\u{f03cc}"),
    ("Edit", "\u{f03ed}"),
    ("Quick preview", "\u{f06d0}"),
    ("Cut", "\u{f0190}"),
    ("Copy", "\u{f018f}"),
    ("Copy to other pane", "\u{f018f}"),
    ("Copy to…", "\u{f018f}"),
    ("Paste", "\u{f0192}"),
    ("Paste into folder", "\u{f0192}"),
    ("Paste with verification", "\u{f0cc8}"),
    ("Move to other pane", "\u{f0054}"),
    ("Move to…", "\u{f0054}"),
    ("Copy path", "\u{f0339}"),
    ("Rename…", "\u{f0cb6}"),
    ("Rename all…", "\u{f0cb6}"),
    ("Compress…", "\u{f120e}"),
    ("Copy with verification to…", "\u{f0cc8}"),
    ("Move with verification to…", "\u{f0cc8}"),
    ("Copy network path", "\u{f048d}"),
    ("Copy smb:// address", "\u{f0339}"),
    ("Find duplicates…", "\u{f018f}"),
    ("Synchronize folders…", "\u{f0450}"),
    ("Extract here", "\u{f03d5}"),
    ("Extract to folder", "\u{f03d5}"),
    ("Add to favorites", "\u{f04d2}"),
    ("Remove from favorites", "\u{f04d2}"),
    ("Analyze space", "\u{f07af}"),
    ("Open terminal here", "\u{f018d}"),
    ("Properties", "\u{f02fd}"),
    ("Move to trash", "\u{f0a7a}"),
    ("Delete permanently", "\u{f0a7a}"),
    ("Empty the trash", "\u{f0a7a}"),
    ("Restore", "\u{f099b}"),
    ("New folder…", "\u{f0b9d}"),
    ("New file…", "\u{f0eed}"),
    ("Select all", "\u{f0486}"),
    ("Select by pattern…", "\u{f0233}"),
    ("Show hidden files", "\u{f06d0}"),
    ("Hide hidden files", "\u{f06d1}"),
    ("Reload", "\u{f0450}"),
];

/// The icon of a context menu row, by its English label.
fn menu_icon(label: &str) -> &'static str {
    MENU_ICONS.iter().find(|(l, _)| *l == label).map(|(_, g)| *g).unwrap_or("")
}
