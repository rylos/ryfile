//! The list's settings that rynas has: relative dates, today's dates, system folders in
//! gray, the view and sort remembered for each folder, letters that jump to a name, vim
//! keys, folder sizes and the "Sort by" menu of the empty space.

use crate::app::App;
use crate::config::{Config, FolderView, ViewMode};
use crate::egui;
use crate::fsx::{self, Entry, SortKey};
use crate::i18n::{tr, trf};
use crate::icons::{self, Tint};
use crate::pane::Loc;

/// The NAS folders rynas grays too (a Synology volume mounted here shows them).
const NAS_SYSTEM: &[&str] = &["#recycle", "#snapshot", "#archive", "@tmp", "@sharebin", "@eaDir"];

/// The colour class of a name with the "System folders in gray" setting.
pub fn tint(e: &Entry, cfg: &Config) -> Tint {
    match icons::tint(e) {
        Tint::System if !cfg.grey_system => Tint::Dir,
        Tint::Dir if cfg.grey_system && NAS_SYSTEM.contains(&e.name.as_str()) => Tint::System,
        t => t,
    }
}

/// The largest unit of a duration in seconds: "42 s", "5 min", "3 h", "2 d".
fn approx(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 86400 {
        trf("{} d", &[&(s / 86400)])
    } else if s >= 3600 {
        trf("{} h", &[&(s / 3600)])
    } else if s >= 60 {
        trf("{} min", &[&(s / 60)])
    } else {
        trf("{} s", &[&s])
    }
}

/// "just now", "5 min ago" this week, the date column's date before (rynas's "Relative dates").
pub fn relative_date(t: i64, full: bool) -> String {
    if t == 0 {
        return "-".into();
    }
    let diff = fsx::now() - t;
    if (0..60).contains(&diff) {
        tr("just now").into()
    } else if (0..7 * 86400).contains(&diff) {
        trf("{} ago", &[&approx(diff)])
    } else {
        fsx::eza_date(t, full)
    }
}

/// Whether a time falls today, here.
pub fn is_today(t: i64) -> bool {
    if t == 0 {
        return false;
    }
    let (a, b) = (fsx::local_time(t), fsx::local_time(fsx::now()));
    (a.year, a.month, a.day) == (b.year, b.month, b.day)
}

/// The folders remembered: the 500 latest.
const KEEP_VIEWS: usize = 500;

impl App {
    /// Each frame: a pane that entered a folder takes that folder's view and sort ("Remember
    /// view and sort for each folder", else it keeps its own); a view or sort changed by
    /// hand becomes the last one used, and the folder's own.
    pub fn remember_views(&mut self) {
        let per = self.cfg.per_folder;
        for t in 0..self.tabs.len() {
            for s in 0..self.tabs[t].panes.len() {
                let p = &self.tabs[t].panes[s];
                let now = (p.loc.clone(), p.view, p.sort, p.ascending, p.group);
                match &p.view_seen {
                    Some(seen) if seen.0 == now.0 => {
                        if (seen.1, seen.2, seen.3, seen.4) == (now.1, now.2, now.3, now.4) {
                            continue;
                        }
                        self.cfg.view = now.1;
                        self.cfg.sort = now.2;
                        self.cfg.ascending = now.3;
                        self.cfg.group_by = now.4;
                        if per && let Loc::Dir(d) = &now.0 {
                            let key = d.to_string_lossy().into_owned();
                            let views = &mut self.cfg.folder_views;
                            views.retain(|v| v.path != key);
                            views.push(FolderView { path: key, view: now.1, sort: now.2, ascending: now.3, group: now.4 });
                            if views.len() > KEEP_VIEWS {
                                views.remove(0);
                            }
                        }
                    }
                    _ => {
                        if per && let Loc::Dir(d) = &now.0 {
                            let key = d.to_string_lossy();
                            let (view, sort, ascending, group) =
                                self.cfg.folder_views.iter().rev().find(|v| v.path == key).map(|v| (v.view, v.sort, v.ascending, v.group)).unwrap_or((
                                    self.cfg.view,
                                    self.cfg.sort,
                                    self.cfg.ascending,
                                    self.cfg.group_by,
                                ));
                            let p = &mut self.tabs[t].panes[s];
                            if (p.view, p.sort, p.ascending, p.group) != (view, sort, ascending, group) {
                                p.view = if view == ViewMode::Columns && p.flat { ViewMode::List } else { view };
                                p.sort = sort;
                                p.ascending = ascending;
                                p.group = group;
                                p.refresh(&self.cfg);
                                p.scroll_to_cursor = true;
                            }
                        }
                    }
                }
                let p = &mut self.tabs[t].panes[s];
                p.view_seen = Some((p.loc.clone(), p.view, p.sort, p.ascending, p.group));
            }
        }
    }

    /// Letters typed in the panes (no text field focused): "/" opens the filter, the vim
    /// keys when they are on, any other letter jumps to the next name starting like this.
    /// `+`, `-` and `?` are left to their own keys unless a name is being typed.
    pub fn typed(&mut self, text: &str, ctx: &egui::Context) {
        let vim = self.cfg.vim_keys;
        for c in text.chars() {
            let typing = self.pane().typing_name();
            match c {
                // a file chooser: a path typed from its start, in the path field
                '/' | '~' if self.chooser.is_some() && !typing => {
                    let p = self.pane_mut();
                    p.path_edit = Some(c.to_string());
                    ctx.data_mut(|d| d.insert_temp(crate::ui::path_typed_id(), true));
                    return;
                }
                '/' => {
                    let p = self.pane_mut();
                    p.filter_open = true;
                    p.filter_focus = true;
                    return;
                }
                // the filter box's commands (fayt.rs) open it with their character
                '>' | ']' | '=' if !typing => {
                    let p = self.pane_mut();
                    p.filter = c.to_string();
                    p.filter_open = true;
                    p.filter_focus = true;
                    return;
                }
                '+' | '-' | '?' if !typing => {}
                'j' | 'k' | 'h' | 'l' | 'g' | 'G' if vim => self.vim(c, ctx),
                c => self.pane_mut().type_ahead(c),
            }
        }
    }

    fn vim(&mut self, c: char, ctx: &egui::Context) {
        let step =
            if self.pane().view == ViewMode::Grid { ctx.memory(|m| m.data.get_temp::<usize>(egui::Id::unique("grid-cols"))).unwrap_or(1) as isize } else { 1 };
        let p = self.pane_mut();
        let cur = p.cursor as isize;
        match c {
            'j' => p.move_cursor(cur + step, false),
            'k' => p.move_cursor(cur - step, false),
            'h' => p.go_up(ctx),
            'l' => {
                if let Some(e) = p.cursor_entry() {
                    let path = e.path.clone();
                    self.open_path(&path);
                }
            }
            'G' => {
                let n = p.visible.len() as isize;
                p.move_cursor(n - 1, false);
            }
            _ => {
                // gg: two g within half a second
                let now = ctx.input(|i| i.time);
                let id = egui::Id::unique("vim-g");
                let last = ctx.memory(|m| m.data.get_temp::<f64>(id)).unwrap_or(-1.0);
                if now - last < 0.5 {
                    p.move_cursor(0, false);
                    ctx.memory_mut(|m| m.data.remove::<f64>(id));
                } else {
                    ctx.memory_mut(|m| m.data.insert_temp(id, now));
                }
            }
        }
    }

    /// Sorts the focused pane by `key`: the same key again turns the order around.
    pub fn sort_by(&mut self, key: SortKey) {
        let cfg = self.cfg.clone();
        let p = self.pane_mut();
        if p.sort == key {
            p.ascending = !p.ascending;
        } else {
            p.sort = key;
            p.ascending = key == SortKey::Name || key == SortKey::Kind;
        }
        p.refresh(&cfg);
    }

    /// The sizes of the folders among `paths` (all the folders shown when None).
    pub fn compute_sizes(&mut self, paths: Option<Vec<std::path::PathBuf>>) {
        let ctx = self.ctx.clone();
        let p = self.pane_mut();
        let paths = paths.unwrap_or_else(|| p.visible.iter().map(|&i| p.entries[i].path.clone()).collect());
        if p.compute_sizes(paths, &ctx) > 0 {
            self.toast(tr("Computing sizes…"), false);
        }
    }

    /// The "Sort by" submenu of the empty space's context menu, beside the row `row`.
    /// True when an item was clicked (the menu closes).
    pub fn sort_submenu(&mut self, ctx: &egui::Context, row: egui::Rect, row_hovered: bool) -> bool {
        let pal = self.pal;
        let id = egui::Id::unique("ctx-sort-sub");
        let open_id = id.with("open");
        let was_open = ctx.memory(|m| m.data.get_temp::<bool>(open_id)).unwrap_or(false);
        if !row_hovered && !was_open {
            return false;
        }
        let (sort, asc) = (self.pane().sort, self.pane().ascending);
        let mut clicked = None;
        let mut folders = false;
        let group_now = self.pane().group;
        let mut group = None;
        let area = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(row.right_top() + egui::vec2(4.0, -5.0)).constrain(true).show(ctx, |ui| {
            egui::Frame::menu(ui.style())
                .fill(pal.surface2)
                .corner_radius(egui::CornerRadius::same(10))
                .stroke(egui::Stroke::new(1.0, pal.border))
                .inner_margin(egui::Margin::same(5))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let item = |ui: &mut egui::Ui, label: &str, on: bool, mark: &str| -> bool {
                        let (rect, r) = ui.allocate_exact_size(egui::vec2(200.0, 30.0), egui::Sense::click());
                        if r.hovered() {
                            ui.painter().rect_filled(rect, egui::CornerRadius::same(6), pal.sel);
                        }
                        if on {
                            crate::widgets::glyph(ui.painter(), rect.left_center() + egui::vec2(16.0, 0.0), 14.0, "@check", pal.accent);
                        }
                        ui.painter().text(
                            rect.left_center() + egui::vec2(34.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            label,
                            egui::FontId::proportional(14.0),
                            pal.text,
                        );
                        if !mark.is_empty() {
                            ui.painter().text(
                                rect.right_center() - egui::vec2(12.0, 0.0),
                                egui::Align2::RIGHT_CENTER,
                                mark,
                                egui::FontId::proportional(12.0),
                                pal.muted,
                            );
                        }
                        r.clicked()
                    };
                    for (key, label) in
                        [(SortKey::Name, tr("Name")), (SortKey::Size, tr("Size")), (SortKey::Modified, tr("Modified")), (SortKey::Kind, tr("Kind"))]
                    {
                        let mark = if sort == key { if asc { "▲" } else { "▼" } } else { "" };
                        if item(ui, label, sort == key, mark) {
                            clicked = Some(key);
                        }
                    }
                    ui.separator();
                    folders = item(ui, tr("Folders first"), self.cfg.folders_first, "");
                    // the list view's groups
                    ui.separator();
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(200.0, 24.0), egui::Sense::hover());
                    ui.painter().text(
                        rect.left_center() + egui::vec2(12.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        tr("Group by"),
                        egui::FontId::proportional(12.0),
                        pal.subtle,
                    );
                    for g in crate::config::GroupBy::ALL {
                        if item(ui, g.label(), g == group_now, "") {
                            group = Some(g);
                        }
                    }
                });
        });
        let inside = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| area.response.rect.expand(4.0).contains(p));
        ctx.memory_mut(|m| m.data.insert_temp(open_id, inside || row_hovered));
        ctx.memory_mut(|m| m.data.insert_temp(id.with("rect"), area.response.rect));
        if let Some(k) = clicked {
            self.sort_by(k);
        }
        if let Some(g) = group {
            let cfg = self.cfg.clone();
            self.pane_mut().set_group(g, &cfg);
        }
        if folders {
            self.cfg.folders_first = !self.cfg.folders_first;
            let cfg = self.cfg.clone();
            for t in &mut self.tabs {
                for p in &mut t.panes {
                    p.refresh(&cfg);
                }
            }
        }
        let done = clicked.is_some() || folders || group.is_some();
        if done {
            ctx.memory_mut(|m| m.data.remove::<bool>(open_id));
        }
        done
    }

    /// The "Sort by" row of the context menu, in the place `row` kept for it, and its
    /// submenu while the pointer is on either. True when a choice was made.
    pub fn sort_row(&mut self, ctx: &egui::Context, row: egui::Rect) -> bool {
        let pal = self.pal;
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("ctx-menu")));
        let hot = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| row.contains(p));
        let open = ctx.memory(|m| m.data.get_temp::<bool>(egui::Id::unique("ctx-sort-sub").with("open"))).unwrap_or(false);
        if hot || open {
            painter.rect_filled(row, egui::CornerRadius::same(6), pal.sel);
        }
        crate::widgets::glyph(&painter, row.left_center() + egui::vec2(19.0, 0.0), 16.0, "@sort", if hot { pal.text } else { pal.muted });
        painter.text(row.left_center() + egui::vec2(36.0, 0.0), egui::Align2::LEFT_CENTER, tr("Sort by"), egui::FontId::proportional(14.0), pal.text);
        crate::widgets::glyph(&painter, row.right_center() - egui::vec2(12.0, 0.0), 13.0, "@chev", pal.subtle);
        self.sort_submenu(ctx, row, hot)
    }

    /// Whether the pointer is over the "Sort by" submenu (a press there is not outside the menu).
    pub fn over_sort_submenu(&self, ctx: &egui::Context) -> bool {
        let id = egui::Id::unique("ctx-sort-sub");
        let open = ctx.memory(|m| m.data.get_temp::<bool>(id.with("open"))).unwrap_or(false);
        let rect = ctx.memory(|m| m.data.get_temp::<egui::Rect>(id.with("rect")));
        open && rect.is_some_and(|r| ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| r.contains(p)))
    }
}

/// The context menu closed: its submenu with it.
pub fn close_sort_submenu(ctx: &egui::Context) {
    ctx.memory_mut(|m| m.data.remove::<bool>(egui::Id::unique("ctx-sort-sub").with("open")));
}
