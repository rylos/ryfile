//! The chrome around the panes: tab bar, path bar, status bar, context menu, toasts,
//! preview, space analysis, settings and the keyboard help.

use crate::app::{App, Dialog, plural};
use crate::config::ViewMode;
use crate::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use crate::fsx;
use crate::i18n::{tr, trf};
use crate::jobs::Op;
use crate::pane::{DrawCtx, Event, Loc};
use crate::usercmd::Action;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The room a folder's icon chosen by hand takes in its crumb of the path bar.
const CRUMB_ICON: f32 = 19.0;

/// `a` blended towards `b` by `t`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// A flat button with a line icon (a glyph of the icon font) and a tooltip: rynas's
/// `.icon-btn`.
pub fn tool_button(ui: &mut egui::Ui, glyph: &str, tip: &str, enabled: bool, active: bool, pal: &crate::theme::Palette) -> egui::Response {
    crate::widgets::icon_btn(ui, pal, glyph, tip, enabled, active)
}

/// `tool_button` drawn in `rect` (laid out by hand: the tab bar's buttons sit on its bottom).
fn tool_button_at(ui: &mut egui::Ui, rect: Rect, glyph: &str, tip: &str, active: bool, pal: &crate::theme::Palette) -> egui::Response {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| tool_button(ui, glyph, tip, true, active, pal)).inner
}

// Nerd Font glyphs (Material Design and Font Awesome) used by the chrome
pub const G_BACK: &str = "@back";
pub const G_FWD: &str = "@forward";
pub const G_UP: &str = "@up";
pub const G_LIST: &str = "@list";
pub const G_GRID: &str = "@grid";
pub const G_COLUMNS: &str = "@columns";
pub const G_FLAT: &str = "@layers";
pub const G_SUBFOLDERS: &str = "@subfolders";
/// The pause in the typing after which the filter box searches the subfolders (SynoFile's)
const SEARCH_PAUSE: Duration = Duration::from_millis(220);
pub const G_SPLIT: &str = "@split";
pub const G_INFO: &str = "@info";
pub const G_LOCK: &str = "@lock";
pub const G_UNLOCK: &str = "@unlock";
pub const G_PAIR: &str = "@link";
pub const G_MENU: &str = "@more";
pub const G_PLUS: &str = "@plus";
pub const G_CLOSE: &str = "@close";
pub const G_HOME: &str = "\u{f02dc}";
pub const G_TRASH_FULL: &str = "\u{f0a7a}";
pub const G_TRASH_EMPTY: &str = "\u{f09e7}";
pub const G_DRIVE: &str = "\u{f02ca}";
pub const G_USB: &str = "\u{f0553}";
pub const G_NET: &str = "@server";
pub const G_PHONE: &str = "@phone";
pub const G_EJECT: &str = "@eject";
pub const G_STAR: &str = "\u{f04ce}";
pub const G_ROOT: &str = "\u{f0a0a}";
pub const G_RECENT: &str = "@clock";
pub const G_FOLDER: &str = "\u{f024b}";
pub const G_TRANSFER: &str = "@transfers";
pub const G_SIDEBAR: &str = "@sidebar";
pub const G_REFRESH: &str = "@refresh";
pub const G_EYE: &str = "@eye";
pub const G_CHEVRON: &str = "@chev";
pub const G_PIN: &str = "@pin";

/// The tabs' widths (90 to 280 px) and which of them also tell their server: `names` wide with
/// the title alone, `extra` the server's name. The servers' names are the first to go when the
/// tabs do not fit in `room`.
fn tab_widths(names: &[f32], extra: &[f32], room: f32) -> (Vec<f32>, Vec<bool>) {
    let told: Vec<bool> = names.iter().zip(extra).map(|(n, e)| *e > 0.0 && n + e <= 280.0).collect();
    let full: Vec<f32> = names.iter().zip(extra).zip(&told).map(|((n, e), t)| (if *t { n + e } else { *n }).clamp(90.0, 280.0)).collect();
    if full.iter().sum::<f32>() <= room {
        return (full, told);
    }
    (names.iter().map(|n| n.clamp(90.0, 280.0)).collect(), vec![false; names.len()])
}

impl App {
    /// The icon of the tab `i` and its colour: its folder's, the server's, the trash's.
    pub fn tab_icon(&self, i: usize) -> (&'static str, Color32) {
        let pal = &self.pal;
        match &self.tabs[i].pane().loc {
            Loc::Trash => (if self.trash_empty { G_TRASH_EMPTY } else { G_TRASH_FULL }, pal.t_blue),
            Loc::Recent => (G_RECENT, pal.t_blue),
            Loc::Dir(p) => match crate::vfs::split(p) {
                // on a server: the connection's icon, as in the sidebar
                Some((id, _)) => {
                    let phone = crate::vfs::connection(&id).is_some_and(|c| c.kind == crate::conns::Kind::Mtp);
                    let root = crate::conns::join(&id, &[]);
                    (crate::icons::dir_glyph(&root, if phone { G_PHONE } else { G_NET }), crate::icons::dir_color(&root, "", pal).unwrap_or(pal.t_blue))
                }
                None => {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let auto = if p == &fsx::home() { G_HOME } else { crate::icons::folder_glyph(&name) };
                    // a folder's icon chosen by hand (iconpick.rs)
                    (crate::icons::dir_glyph(p, auto), crate::icons::dir_color(p, &name, pal).unwrap_or(pal.t_blue))
                }
            },
        }
    }

    /// rynas's tab bar: 40 px on the page's background, the tabs standing on its bottom
    /// line (33 px, rounded on top), the one shown on the surface with an accent bar on
    /// top; the sidebar button, the + of a new tab; the transfers and the menu on the right.
    pub fn draw_tabbar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        egui::Panel::top("tabbar").exact_size(40.0).frame(egui::Frame::NONE.fill(pal.bg)).show(ui, |ui| {
            let bar = ui.max_rect();
            ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, pal.border));
            // the bar's buttons are centred on the tabs' titles (16.5 px above the line)
            let btn = |x: f32| Rect::from_min_size(Pos2::new(x, bar.bottom() - 16.5 - 15.0), Vec2::splat(30.0));
            // the sidebar's button, lit when the sidebar shows: centred in the bar, its box
            // would sit on the line if it followed the tabs' titles
            let side_r = Rect::from_min_size(Pos2::new(bar.left() + 6.0, bar.bottom() - 34.0), Vec2::splat(30.0));
            if tool_button_at(ui, side_r, G_SIDEBAR, tr("Sidebar (Ctrl+B)"), self.panels_shown.0, &pal).clicked() {
                self.toggle_sidebar();
            }
            // the right side: the close button where the window has no title bar of its
            // own (Hyprland, sway, niri…), the menu, the transfers
            let mut right = bar.right() - 8.0;
            if bare_window() {
                let close_r = btn(right - 30.0);
                right -= 34.0;
                let r = tool_button_at(ui, close_r, G_CLOSE, tr("Close window"), false, &pal);
                if r.hovered() {
                    ui.painter().rect_filled(close_r, CornerRadius::same(7), pal.crit.gamma_multiply(0.85));
                    crate::widgets::glyph(ui.painter(), close_r.center(), 14.0, G_CLOSE, Color32::WHITE);
                }
                if r.clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            let menu_r = btn(right - 30.0);
            let r = tool_button_at(ui, menu_r, G_MENU, tr("Menu"), false, &pal);
            egui::Popup::menu(&r).frame(menu_frame(ui, &pal)).show(|ui| {
                use crate::widgets::{menu_row, menu_sep};
                ui.set_min_width(260.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                if menu_row(ui, &pal, "@settings", tr("Settings"), "Ctrl+,", false).clicked() {
                    self.settings_open = true;
                }
                if menu_row(ui, &pal, "@keyboard", tr("Keyboard shortcuts"), "F1", false).clicked() {
                    self.keys_open = true;
                }
                menu_sep(ui, &pal);
                let can_search = self.pane().can_search();
                ui.add_enabled_ui(can_search, |ui| {
                    if menu_row(ui, &pal, crate::dialogs::G_SEARCH, tr("Advanced search…"), "Ctrl+Alt+F", false).clicked() {
                        self.open_adv_search();
                    }
                });
                let (g, l) = if self.cfg.show_hidden { ("@eyeOff", tr("Hide hidden files")) } else { ("@eye", tr("Show hidden files")) };
                if menu_row(ui, &pal, g, l, "Ctrl+H", false).clicked() {
                    self.toggle_hidden();
                }
                if menu_row(ui, &pal, "@split", if self.tab().panes.len() == 2 { tr("Single pane") } else { tr("Dual pane") }, "F3", false).clicked() {
                    self.toggle_split();
                }
                if self.tab().panes.len() == 2 {
                    let on = self.tab().lock;
                    if menu_row(ui, &pal, if on { "@check" } else { G_LOCK }, tr("Navigation lock"), "Ctrl+Shift+L", false).clicked() {
                        self.toggle_lock();
                    }
                    let (cur, side) = (self.cur, self.tab().focus);
                    let offer = self.pair_offer(cur, side).is_some();
                    if ui.add_enabled_ui(offer, |ui| menu_row(ui, &pal, G_PAIR, tr("Open the paired folder"), "", false)).inner.clicked() {
                        self.open_paired(cur, side);
                    }
                }
                let lr = menu_row(ui, &pal, "@layers", tr("Layouts"), "", false);
                crate::widgets::glyph(ui.painter(), lr.rect.right_center() - Vec2::new(12.0, 0.0), 13.0, "@chev", pal.subtle);
                let style = move |s: &mut egui::Style| {
                    s.visuals.window_fill = pal.surface2;
                    s.visuals.window_stroke = Stroke::new(1.0, pal.border_strong);
                    s.visuals.menu_corner_radius = CornerRadius::same(10);
                    s.spacing.menu_margin = egui::Margin::same(5);
                    s.spacing.item_spacing.y = 0.0;
                };
                egui::containers::menu::SubMenu::new().config(egui::containers::menu::MenuConfig::new().style(style)).show(ui, &lr, |ui| self.layouts_menu(ui));
                if menu_row(ui, &pal, "@transfers", tr("Transfers"), "Ctrl+J", false).clicked() {
                    self.drawer_open = true;
                }
                let k_sync = crate::usercmd::label(&self.cfg.keys, crate::usercmd::Action::Sync, "Ctrl+Shift+Y");
                if menu_row(ui, &pal, "@refresh", tr("Synchronize folders…"), &k_sync, false).clicked() {
                    self.start_sync();
                }
                if menu_row(ui, &pal, "@external", tr("Default applications and file types…"), "", false).clicked() {
                    self.assoc = Some(crate::assoc_ui::Assoc::new(ui.ctx()));
                }
                menu_sep(ui, &pal);
                if menu_row(ui, &pal, "@info", tr("About ryfile"), "", false).clicked() {
                    self.about_open = true;
                }
            });
            let xfer_r = Rect::from_min_size(Pos2::new(menu_r.left() - 4.0 - 34.0, menu_r.center().y - 17.0), Vec2::splat(34.0));
            self.transfer_button(ui, xfer_r);
            // the tabs, each as wide as its title (90 to 280 px), narrower when they do not fit
            let left = bar.left() + 6.0 + 30.0 + 4.0;
            let right = xfer_r.left() - 8.0;
            let n = self.tabs.len();
            let font = FontId::proportional(14.0);
            // a folder on a server says which one after its name, where there is room for it
            let servers: Vec<Option<String>> = self.tabs.iter().map(|t| t.pane().loc.server().map(|s| format!(" · {s}"))).collect();
            let wide = |t: String| ui.painter().layout_no_wrap(t, font.clone(), pal.text).size().x;
            let names: Vec<f32> = self.tabs.iter().map(|t| 12.0 + 14.0 + 7.0 + wide(t.pane().title()) + 7.0 + 20.0 + 6.0).collect();
            let extra: Vec<f32> = servers.iter().map(|s| s.clone().map_or(0.0, wide)).collect();
            let room = (right - left - 30.0 - 6.0 - 2.0 * n as f32).max(60.0);
            let (mut widths, told) = tab_widths(&names, &extra, room);
            let total: f32 = widths.iter().sum();
            if total > room {
                let k = room / total;
                for w in &mut widths {
                    *w = (*w * k).max(60.0);
                }
            }
            let mut close = None;
            let mut select = None;
            let mut reorder = None;
            let mut pin = None;
            let mut x = left;
            for (i, &tab_w) in widths.iter().enumerate() {
                let title = self.tabs[i].pane().title();
                let (glyph, tint) = self.tab_icon(i);
                let active = i == self.cur;
                let h = if active { 34.0 } else { 33.0 };
                let rect = Rect::from_min_size(Pos2::new(x, bar.bottom() - h), Vec2::new(tab_w, h));
                x += tab_w + 2.0;
                let resp = ui.interact(rect, ui.scope_id().with(("tab", i)), Sense::click_and_drag());
                // a tab dragged along the bar moves (rynas's tabs): a line shows where it lands
                resp.dnd_set_drag_payload(TabDrag(i));
                if let Some(d) = resp.dnd_hover_payload::<TabDrag>()
                    && d.0 != i
                {
                    let after = ui.ctx().pointer_latest_pos().is_some_and(|p| p.x > rect.center().x);
                    let lx = if after { rect.right() + 1.0 } else { rect.left() - 1.0 };
                    ui.painter().vline(lx, rect.y_range().shrink(4.0), Stroke::new(2.0, pal.accent));
                    if resp.dnd_release_payload::<TabDrag>().is_some() {
                        reorder = Some((d.0, crate::sideorder::drop_index(d.0, i, after)));
                    }
                }
                if resp.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                let radius = CornerRadius { nw: 9, ne: 9, sw: 0, se: 0 };
                if active {
                    ui.painter().rect_filled(rect, radius, pal.surface);
                    // the border on three sides, open at the bottom
                    let r = rect.shrink(0.5);
                    let pts = vec![
                        r.left_bottom() + Vec2::new(0.0, 1.0),
                        r.left_top() + Vec2::new(0.0, 9.0),
                        r.left_top() + Vec2::new(2.6, 2.6),
                        r.left_top() + Vec2::new(9.0, 0.0),
                        r.right_top() - Vec2::new(9.0, 0.0),
                        r.right_top() + Vec2::new(-2.6, 2.6),
                        r.right_top() + Vec2::new(0.0, 9.0),
                        r.right_bottom() + Vec2::new(0.0, 1.0),
                    ];
                    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.0, pal.border)));
                    let accent = Rect::from_min_max(Pos2::new(rect.left() + 10.0, rect.top() - 1.0), Pos2::new(rect.right() - 10.0, rect.top() + 1.0));
                    ui.painter().rect_filled(accent, CornerRadius::same(2), pal.accent);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, radius, pal.surface2);
                }
                let cy = rect.center().y + if active { 0.5 } else { 0.0 };
                let painter = ui.painter_at(Rect::from_min_max(rect.min, Pos2::new(rect.right() - 28.0, rect.bottom())));
                crate::widgets::glyph(&painter, Pos2::new(rect.left() + 12.0 + 7.0, cy), 14.0, glyph, tint);
                let name = painter.text(
                    Pos2::new(rect.left() + 12.0 + 14.0 + 7.0, cy),
                    Align2::LEFT_CENTER,
                    title,
                    font.clone(),
                    if active || resp.hovered() { pal.text } else { pal.muted },
                );
                if let Some(s) = servers[i].as_ref().filter(|_| told[i]) {
                    painter.text(Pos2::new(name.right(), cy), Align2::LEFT_CENTER, s, font.clone(), pal.subtle);
                }
                let xr = Rect::from_center_size(Pos2::new(rect.right() - 6.0 - 10.0, cy), Vec2::splat(20.0));
                let xresp = ui.interact(xr, ui.scope_id().with(("tabx", i)), Sense::click());
                if xresp.hovered() {
                    ui.painter().rect_filled(xr, CornerRadius::same(5), pal.surface3);
                }
                let xc = if xresp.hovered() {
                    pal.text
                } else if active || resp.hovered() {
                    pal.subtle
                } else {
                    pal.subtle.gamma_multiply(0.6)
                };
                // a pinned tab has its pin where the others have the close button: a click unpins it
                let pinned = self.tabs[i].pinned;
                crate::widgets::glyph(ui.painter(), xr.center(), if pinned { 13.0 } else { 12.0 }, if pinned { G_PIN } else { G_CLOSE }, xc);
                if xresp.clicked() && pinned {
                    pin = Some(i);
                } else if xresp.clicked() || resp.middle_clicked() {
                    close = Some(i);
                } else if resp.clicked() {
                    select = Some(i);
                }
                if pinned {
                    xresp.on_hover_text(tr("Unpin tab"));
                }
                egui::Popup::context_menu(&resp).frame(menu_frame(ui, &pal)).show(|ui| {
                    use crate::widgets::menu_row;
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let label = if pinned { tr("Unpin tab") } else { tr("Pin tab") };
                    if menu_row(ui, &pal, G_PIN, label, "", false).clicked() {
                        pin = Some(i);
                    }
                    if !pinned && menu_row(ui, &pal, G_CLOSE, tr("Close tab"), "Ctrl+W", false).clicked() {
                        close = Some(i);
                    }
                });
                if let Some(d) = self.tabs[i].pane().dir() {
                    crate::dnd::over(&resp, d);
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
                let loc = &self.tabs[i].pane().loc;
                resp.on_hover_text(loc.path().map(crate::vfs::display).unwrap_or_else(|| loc.title()));
            }
            if tool_button_at(ui, btn(x + 6.0), G_PLUS, tr("New tab (Ctrl+T)"), false, &pal).clicked() {
                self.new_tab_here();
            }
            if let Some(i) = select {
                self.cur = i;
            }
            if let Some((from, to)) = reorder {
                let current = self.cur;
                let mut order: Vec<usize> = (0..self.tabs.len()).collect();
                if crate::sideorder::move_in(&mut order, from, to) {
                    crate::sideorder::move_in(&mut self.tabs, from, to);
                    self.cur = order.iter().position(|&k| k == current).unwrap_or(0);
                    // a tab dropped among the pinned ones goes back after them, and the other way
                    self.pinned_first();
                }
            }
            if let Some(i) = pin {
                self.toggle_pin(i);
            }
            if let Some(i) = close {
                self.close_tab(i);
            }
        });
    }

    /// rynas's status bar: 26 px, a line above, the faint text at 12 px; the selection in
    /// bold, the free space of the drive with its usage bar on the right.
    pub fn draw_statusbar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        egui::Panel::bottom("status").exact_size(26.0).frame(egui::Frame::NONE.fill(pal.surface).inner_margin(egui::Margin::symmetric(12, 0))).show(ui, |ui| {
            let full = ui.max_rect().expand2(Vec2::new(12.0, 0.0));
            ui.painter().hline(full.x_range(), full.top() + 0.5, Stroke::new(1.0, pal.border));
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let p = self.pane();
                let free = p.free;
                let total = p.visible.len();
                let small = |t: &str, c: Color32| RichText::new(t).size(12.0).color(c);
                if p.loading {
                    ui.add(egui::Spinner::new().size(12.0).color(pal.subtle));
                }
                ui.label(small(&plural(total, "item", "items"), pal.subtle));
                if p.dir().is_some_and(crate::arcfs::in_archive) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                        // SynoFile's and rynas's `.statusbar .ro`: in the warning colour
                        crate::widgets::glyph(ui.painter(), r.center(), 13.0, crate::dialogs::G_ARCHIVE, pal.warn);
                        ui.label(small(tr("Archive · read-only"), pal.warn));
                    });
                }
                // only with a selection: a walk over 100k entries per frame otherwise
                if !p.selected.is_empty() {
                    let (n, bytes) = p.selection_summary();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(RichText::new(trf("{} selected", &[&n])).size(12.0).color(pal.muted).family(FontFamily::Name("bold".into())));
                        ui.label(small(&format!(" · {}", fsx::human(bytes)), pal.subtle));
                    });
                }
                if let Some(e) = &p.error
                    && !p.visible.is_empty()
                {
                    ui.label(small(e, pal.warn));
                }
                if p.adv.is_some() && p.loading {
                    // the items looked at so far, counted by the search's thread
                    let seen = p.adv_seen.load(std::sync::atomic::Ordering::Relaxed);
                    ui.label(small(&trf("Searching… {} looked at", &[&fsx::human_count(seen as u64)]), pal.subtle));
                    ui.ctx().request_repaint_after(Duration::from_millis(250));
                }
                if p.search.is_some() || p.flat {
                    ui.label(small(tr("Esc to go back to the folder"), pal.subtle));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if let Some((free, tot)) = free {
                        let used = 1.0 - free as f32 / tot.max(1) as f32;
                        let (r, _) = ui.allocate_exact_size(Vec2::new(70.0, 3.0), Sense::hover());
                        ui.painter().rect_filled(r, CornerRadius::same(2), pal.surface3);
                        let mut f = r;
                        f.set_width((r.width() * used).max(2.0));
                        let c = if used > 0.95 {
                            pal.crit
                        } else if used > 0.85 {
                            pal.warn
                        } else {
                            pal.accent
                        };
                        ui.painter().rect_filled(f, CornerRadius::same(2), c);
                        ui.label(small(&trf("{} free of {}", &[&fsx::human(free), &fsx::human(tot)]), pal.subtle));
                    }
                });
            });
        });
    }

    pub fn draw_pane(&mut self, ui: &mut egui::Ui, tab: usize, side: usize, focused: bool) -> Vec<Event> {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        let mut events = Vec::new();
        // the toolbar (rynas's `.toolbar`): back, forward, up, refresh, the path, the filter,
        // the views, hidden files, dual pane, info panel
        let split = self.tabs[tab].panes.len() == 2;
        // the side panels' buttons are lit for the panels drawn (a narrow window leaves some out)
        let (show_hidden, info_on) = (self.cfg.show_hidden, self.panels_shown.1);
        // a file chooser has one pane and no tab bar: the sidebar's button takes the dual
        // pane's place, and no new tab is offered
        let chooser = self.chooser.is_some();
        let sidebar_on = self.panels_shown.0;
        let mut want_sidebar = false;
        let (mut want_hidden, mut want_split, mut want_info) = (false, false, false);
        // the navigation lock (link.rs) in two panes, and the folder paired with this one's
        let (lock_shown, lock_on) = (split && !chooser, self.tabs[tab].lock);
        let offer = self.pair_offer(tab, side);
        let (mut want_lock, mut want_pair) = (false, false);
        let lock_tip = tr("Navigation lock (Ctrl+Shift+L): the other pane follows into the same-named folders, up, back and forward");
        let pair_tip = offer.as_ref().map(|to| trf("Open the paired folder in the other pane: {}", &[&crate::link::pair_text(to)])).unwrap_or_default();
        // rynas's `.b-new`: the + of the toolbar, for when no empty space is left to click
        let mut want_new: Option<u8> = None;
        // a view chosen from the » menu: list, grid, columns, flat
        let mut want_over: Option<u8> = None;
        let mut want_adv = false;
        // a command of the filter box (fayt.rs), done once the pane is no longer borrowed
        let mut filter_act: Option<FilterAct> = None;
        let mut want_group: Option<crate::config::GroupBy> = None;
        let bar = egui::Frame::NONE.fill(pal.surface).inner_margin(egui::Margin::symmetric(8, 6)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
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
                if tool_button(ui, G_REFRESH, tr("Refresh (Ctrl+R)"), true, false, &pal).clicked() {
                    p.reload(&ctx);
                    events.push(Event::Focus);
                }
                // the filter box narrows in two panes and on a narrow window; the path keeps the room
                // narrow (two panes, a small window): as rynas, the filter is its icon until used
                // and, only when the path would be squeezed, the hidden-files, dual-pane and info
                // buttons leave (their keys and the menu stay)
                let wide = ui.available_width();
                let filter_w = if wide < 820.0 {
                    if p.filter_open { 150.0 } else { 34.0 }
                } else if split {
                    110.0
                } else {
                    190.0
                };
                // as Dolphin's toolbar: what does not fit goes into a » menu at its end, the
                // hidden-files, dual-pane and info buttons first, then the views; the path keeps
                // room for a few folders (280 px) while it can, then 200
                let fixed = filter_w + 4.0 + 34.0 + 4.0;
                let side_n = 3 + usize::from(lock_shown) + usize::from(offer.is_some());
                let (seg_w, side_w, over_w) = (124.0, side_n as f32 * 34.0, 34.0);
                let side_btns = wide - fixed - seg_w - side_w >= 280.0;
                let seg_shown = side_btns || wide - fixed - seg_w - over_w >= 200.0;
                let right_w = fixed + if seg_shown { seg_w } else { 0.0 } + if side_btns { side_w } else { over_w };
                let crumbs_w = (ui.available_width() - right_w).max(40.0);
                if let Some(text) = &mut p.path_edit {
                    let id = ui.scope_id().with(("path-edit", tab, side));
                    let cwd = p.loc.path().map(Path::to_path_buf);
                    // completion (pathcomplete.rs): Tab and the arrows were kept from egui
                    // for it (raw_input_hook), the item lit by the arrows, the list's place
                    let keys: Vec<egui::Key> = ui.data_mut(|d| d.remove_temp(path_keys_id())).unwrap_or_default();
                    let mut lit: Option<usize> = ui.data(|d| d.get_temp(id.with("lit"))).flatten();
                    let list_rect: Option<Rect> = ui.data(|d| d.get_temp(id.with("list")));
                    // rynas's `.path-input`: the accent border, the page's background, monospace
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let edit = egui::TextEdit::singleline(text)
                        .id(id)
                        .hint_text(tr("Path"))
                        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 6)))
                        .font(FontId::monospace(13.0))
                        .text_color(pal.text)
                        .desired_width(crumbs_w - 20.0)
                        .min_size(Vec2::new(crumbs_w, 30.0));
                    let r = ui.add(edit);
                    ui.painter()
                        .set(bg, egui::epaint::RectShape::new(r.rect, CornerRadius::same(7), pal.bg, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside));
                    // a press on the list of names takes the keyboard from the field: not a
                    // way out of it
                    let on_list = list_rect.is_some_and(|lr| ui.input(|i| i.pointer.press_origin().is_some_and(|o| lr.contains(o))));
                    if !r.has_focus() && (!r.lost_focus() || on_list) {
                        r.request_focus();
                        // the whole path selected: typing replaces it; a path begun by typing
                        // `/` or `~` in the pane goes on from its end
                        let n = text.chars().count();
                        let from = if on_list || ui.data_mut(|d| d.remove_temp::<bool>(path_typed_id())).unwrap_or(false) { n } else { 0 };
                        let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(from), egui::text::CCursor::new(n))));
                        st.store(ui.ctx(), id);
                    }
                    let cands = crate::pathcomplete::candidates(text, cwd.as_deref()).unwrap_or_default();
                    if r.changed() {
                        lit = None;
                    }
                    let n_items = cands.items.len();
                    // a single name already typed out whole is nothing to offer
                    let offer = n_items > 0 && !(n_items == 1 && cands.apply(0).is_some_and(|a| a == *text || a.trim_end_matches('/') == text.as_str()));
                    let mut put: Option<String> = None;
                    for key in keys {
                        match key {
                            egui::Key::Tab => put = lit.and_then(|i| cands.apply(i)).or_else(|| cands.complete()),
                            egui::Key::ArrowDown if offer => lit = Some(lit.map_or(0, |i| (i + 1) % n_items)),
                            egui::Key::ArrowUp if offer => lit = Some(lit.map_or(n_items - 1, |i| (i + n_items - 1) % n_items)),
                            _ => {}
                        }
                    }
                    let mut list_now = None;
                    if offer && (r.has_focus() || on_list) {
                        let (picked, rect) = complete_list(ui, &pal, id, r.rect, &cands, lit);
                        list_now = Some(rect);
                        if let Some(i) = picked {
                            put = cands.apply(i);
                        }
                    }
                    if let Some(t) = put {
                        *text = t;
                        lit = None;
                        // the caret after what was put in
                        let n = text.chars().count();
                        let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(n))));
                        st.store(ui.ctx(), id);
                        r.request_focus();
                    }
                    let (frame, focused) = (ui.ctx().cumulative_frame_nr(), r.has_focus());
                    ui.data_mut(|d| {
                        d.insert_temp(id.with("lit"), lit);
                        match list_now {
                            Some(rect) => {
                                d.insert_temp(id.with("list"), rect);
                            }
                            None => d.remove::<Rect>(id.with("list")),
                        }
                        d.insert_temp(path_state_id(), (frame, focused, offer));
                    });
                    if r.lost_focus() && !on_list {
                        ui.data_mut(|d| d.remove::<(u64, bool, bool)>(path_state_id()));
                        let go = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        // Enter on a name lit by the arrows goes there
                        if go && let Some(t) = lit.and_then(|i| cands.apply(i)) {
                            *text = t;
                        }
                        // a path that is not absolute starts from the folder shown
                        let typed = fsx::expand_tilde(text);
                        let target = match &cwd {
                            Some(c) if !typed.is_absolute() && crate::vfs::resolve_address(text).is_none() && !text.trim().is_empty() => c.join(typed),
                            _ => typed,
                        };
                        let address = crate::vfs::resolve_address(text);
                        p.path_edit = None;
                        if go && let Some(a) = address {
                            match a {
                                Ok(dir) => p.go(Loc::Dir(dir), &ctx),
                                Err(conn) => {
                                    // a server not saved yet: the form, filled in
                                    let mut f = crate::dialogs::ConnForm::new(None);
                                    f.port = if conn.port == 0 { String::new() } else { conn.port.to_string() };
                                    f.conn = crate::conns::Conn { id: String::new(), ..conn };
                                    self.dialog = crate::app::Dialog::Connect(Box::new(f));
                                }
                            }
                        } else if go {
                            // inside an archive: a folder opens, a file is shown in its folder
                            let in_arch = !crate::vfs::is_remote(&target) && crate::arcfs::locate(&target).is_some();
                            let arch_file = in_arch && crate::arcfs::stat(&target).is_some_and(|e| !e.is_dir_like());
                            if crate::vfs::is_remote(&target) || target.is_dir() || in_arch && !arch_file {
                                p.go(Loc::Dir(target), &ctx);
                            } else if chooser && target.is_file() {
                                // a file chooser: the file typed is the one picked
                                events.push(Event::Open(target));
                            } else if target.exists() || arch_file {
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
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if !side_btns {
                        let r = tool_button(ui, "@chevs", tr("More"), true, false, &pal);
                        let p = &self.tabs[tab].panes[side];
                        let (view, flat, flat_ok, group) = (p.view, p.flat, p.loc != Loc::Trash, p.group);
                        egui::Popup::menu(&r)
                            .align(egui::RectAlign::BOTTOM_END)
                            .frame(
                                egui::Frame::menu(ui.style())
                                    .fill(pal.surface2)
                                    .corner_radius(CornerRadius::same(10))
                                    .stroke(Stroke::new(1.0, pal.border_strong))
                                    .inner_margin(egui::Margin::same(5)),
                            )
                            .show(|ui| {
                                use crate::widgets::{menu_row, menu_sep};
                                ui.set_max_width(320.0);
                                ui.spacing_mut().item_spacing.y = 0.0;
                                // the one on shows a check in place of its icon
                                let mark = |on: bool, g: &'static str| if on { "@check" } else { g };
                                if !seg_shown {
                                    let views = [
                                        (ViewMode::List, G_LIST, tr("List"), "Ctrl+1"),
                                        (ViewMode::Grid, G_GRID, tr("Grid"), "Ctrl+2"),
                                        (ViewMode::Columns, G_COLUMNS, tr("Columns"), "Ctrl+3"),
                                    ];
                                    for (i, (m, g, label, key)) in views.into_iter().enumerate() {
                                        if menu_row(ui, &pal, mark(view == m, g), label, key, false).clicked() {
                                            want_over = Some(i as u8);
                                        }
                                    }
                                    ui.add_enabled_ui(flat_ok, |ui| {
                                        if menu_row(ui, &pal, mark(flat, G_FLAT), tr("Flat view"), "Ctrl+Shift+F", false).clicked() {
                                            want_over = Some(3);
                                        }
                                    });
                                }
                                // the list view's groups
                                want_group = crate::pane::group_menu(ui, &pal, group).or(want_group);
                                menu_sep(ui, &pal);
                                let label = if show_hidden { tr("Hide hidden files") } else { tr("Show hidden files") };
                                if menu_row(ui, &pal, mark(show_hidden, G_EYE), label, "Ctrl+H", false).clicked() {
                                    want_hidden = true;
                                }
                                if chooser {
                                    if menu_row(ui, &pal, mark(sidebar_on, G_SIDEBAR), tr("Sidebar"), "Ctrl+B", false).clicked() {
                                        want_sidebar = true;
                                    }
                                } else if menu_row(ui, &pal, mark(split, G_SPLIT), tr("Dual pane"), "F3", false).clicked() {
                                    want_split = true;
                                }
                                if lock_shown
                                    && menu_row(ui, &pal, mark(lock_on, G_LOCK), tr("Navigation lock"), "Ctrl+Shift+L", false).on_hover_text(lock_tip).clicked()
                                {
                                    want_lock = true;
                                }
                                if offer.is_some() && menu_row(ui, &pal, G_PAIR, tr("Open the paired folder"), "", false).on_hover_text(&pair_tip).clicked() {
                                    want_pair = true;
                                }
                                if menu_row(ui, &pal, mark(info_on, G_INFO), tr("Info panel"), "Ctrl+I", false).clicked() {
                                    want_info = true;
                                }
                            });
                    }
                    let p = &self.tabs[tab].panes[side];
                    let can_make = p.dir().is_some_and(|d| !crate::arcfs::in_archive(d));
                    let r = tool_button(ui, G_PLUS, tr("New"), true, false, &pal);
                    egui::Popup::menu(&r)
                        .align(egui::RectAlign::BOTTOM_END)
                        .frame(
                            egui::Frame::menu(ui.style())
                                .fill(pal.surface2)
                                .corner_radius(CornerRadius::same(10))
                                .stroke(Stroke::new(1.0, pal.border_strong))
                                .inner_margin(egui::Margin::same(5)),
                        )
                        .show(|ui| {
                            use crate::widgets::{menu_row, menu_sep};
                            ui.set_max_width(300.0);
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.add_enabled_ui(can_make, |ui| {
                                if menu_row(ui, &pal, "@folderPlus", tr("New folder…"), "F7", false).clicked() {
                                    want_new = Some(0);
                                }
                                if menu_row(ui, &pal, "@file", tr("New file…"), "Shift+F7", false).clicked() {
                                    want_new = Some(1);
                                }
                            });
                            if !chooser {
                                menu_sep(ui, &pal);
                                if menu_row(ui, &pal, "@plus", tr("New tab"), "Ctrl+T", false).clicked() {
                                    want_new = Some(2);
                                }
                            }
                        });
                    if side_btns {
                        want_info = tool_button(ui, G_INFO, tr("Info panel (Ctrl+I)"), true, info_on, &pal).clicked();
                        if chooser {
                            want_sidebar = tool_button(ui, G_SIDEBAR, tr("Sidebar (Ctrl+B)"), true, sidebar_on, &pal).clicked();
                        } else {
                            want_split = tool_button(ui, G_SPLIT, tr("Dual pane (F3)"), true, split, &pal).clicked();
                        }
                        if lock_shown {
                            want_lock = tool_button(ui, if lock_on { G_LOCK } else { G_UNLOCK }, lock_tip, true, lock_on, &pal).clicked();
                        }
                        if offer.is_some() {
                            want_pair = tool_button(ui, G_PAIR, &pair_tip, true, false, &pal).clicked();
                        }
                        let tip = if show_hidden { tr("Hide hidden files (Ctrl+H)") } else { tr("Show hidden files (Ctrl+H)") };
                        want_hidden = tool_button(ui, G_EYE, tip, true, show_hidden, &pal).clicked();
                    }
                    if seg_shown {
                        let p = &mut self.tabs[tab].panes[side];
                        // the views and the flat view, one segmented control (rynas's `.seg.views`)
                        let flat_ok = p.loc != Loc::Trash;
                        let items = [
                            (G_LIST, tr("List (Ctrl+1)"), p.view == ViewMode::List),
                            (G_GRID, tr("Grid (Ctrl+2)"), p.view == ViewMode::Grid),
                            (G_COLUMNS, tr("Columns (Ctrl+3)"), p.view == ViewMode::Columns),
                            (G_FLAT, tr("Flat view: every file of the subfolders (Ctrl+Shift+F)"), p.flat),
                        ];
                        // laid out right to left: the control's own left-to-right child
                        let seg = ui
                            .allocate_ui_with_layout(Vec2::new(120.0, 30.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                crate::widgets::icon_seg(ui, &pal, &items)
                            })
                            .inner;
                        match seg {
                            Some(0) => p.set_view(ViewMode::List, &self.cfg, &ctx),
                            Some(1) => p.set_view(ViewMode::Grid, &self.cfg, &ctx),
                            Some(2) => p.set_view(ViewMode::Columns, &self.cfg, &ctx),
                            Some(3) if flat_ok => {
                                let f = !p.flat;
                                p.set_flat(f, &ctx);
                            }
                            _ => {}
                        }
                    }
                    // the filter box (rynas's `.filter-box`): always there, typed into to filter
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(filter_w, 30.0), Sense::click());
                    // `]`: the folders to go to (fayt.rs), worked out before the pane is borrowed
                    let jumps = match crate::fayt::FilterMode::parse(&self.tabs[tab].panes[side].filter) {
                        crate::fayt::FilterMode::Jump(q) if self.tabs[tab].panes[side].filter_open => {
                            crate::fayt::jump_matches(q, &self.jump_candidates(tab, side))
                        }
                        _ => Vec::new(),
                    };
                    let p = &mut self.tabs[tab].panes[side];
                    let id = ui.scope_id().with(("filter", tab, side));
                    let focused_box = ui.memory(|m| m.has_focus(id));
                    // a regular expression that does not compile: the box turns red
                    let bad = p.filter.trim_start().starts_with('/') && crate::fayt::bad_regex(&p.filter);
                    ui.painter().rect(
                        rect,
                        CornerRadius::same(7),
                        pal.surface2,
                        Stroke::new(1.0, if bad { pal.crit } else if focused_box { pal.accent } else { pal.border }),
                        egui::StrokeKind::Inside,
                    );
                    // the box's icon tells its commands (fayt.rs)
                    // closed in a narrow bar the box is its icon alone, centred (no subfolders toggle)
                    let only_icon = !p.filter_open && filter_w < 60.0;
                    let icon_r = Rect::from_center_size(if only_icon { rect.center() } else { rect.left_center() + Vec2::new(16.0, 0.0) }, Vec2::splat(22.0));
                    let tip = tr("Filter: letters in order, *.mkv, or /regular expression/\n>command  runs it here (⏎ in a terminal, ⇧⏎ silently)\n]name  goes to a folder\n=2*(3+4)  works it out (⏎ copies)\ntag:name  the items with that tag\nCtrl+⏎  selects what matches");
                    let help = ui.interact(icon_r, id.with("help"), Sense::hover()).on_hover_text(tip);
                    if help.hovered() {
                        ui.painter().text(icon_r.center(), Align2::CENTER_CENTER, "?", FontId::proportional(15.0), pal.text);
                    } else {
                        crate::widgets::glyph(ui.painter(), icon_r.center(), 16.0, "@filter", if focused_box { pal.text } else { pal.muted });
                    }
                                        // the advanced search's icon where the box has room for it
                    let adv_icon = filter_w >= 150.0;
                    let icons_w = if p.filter_open { 48.0 } else { 30.0 } + if adv_icon { 24.0 } else { 0.0 };
                    let text_rect = Rect::from_min_max(rect.min + Vec2::new(28.0, 0.0), rect.max - Vec2::new(icons_w, 0.0));
                    // lights the search of the subfolders (SynoFile's and rynas's toggle)
                    let sr = if only_icon {
                        Rect::NOTHING
                    } else {
                        Rect::from_center_size(Pos2::new(rect.right() - if p.filter_open { 35.0 } else { 15.0 }, rect.center().y), Vec2::splat(22.0))
                    };
                    let can_search = p.can_search() && !only_icon;
                    let sresp = ui
                        .interact(sr, id.with("subfolders"), if can_search { Sense::click() } else { Sense::hover() })
                        .on_hover_text(tr("Search all the subfolders: words in the name, or *.mkv"));
                    // SynoFile's colours: lit on the soft accent, hovered on surface 3
                    if p.sub_mode {
                        ui.painter().rect_filled(sr, CornerRadius::same(5), pal.accent_soft());
                    } else if sresp.hovered() && can_search {
                        ui.painter().rect_filled(sr, CornerRadius::same(5), pal.surface3);
                    }
                    if !only_icon {
                    crate::widgets::glyph(
                        ui.painter(),
                        sr.center(),
                        15.0,
                        G_SUBFOLDERS,
                        if p.sub_mode {
                            pal.accent
                        } else if sresp.hovered() && can_search {
                            pal.text
                        } else {
                            pal.subtle
                        },
                    );
                    }
                    // the advanced search, left of the toggle: lit while its results show
                    if adv_icon {
                        let ar = sr.translate(Vec2::new(-24.0, 0.0));
                        let aresp = ui
                            .interact(ar, id.with("advanced"), if can_search { Sense::click() } else { Sense::hover() })
                            .on_hover_text(tr("Advanced search: name, text inside, size, date (Ctrl+Alt+F)"));
                        let adv_on = p.adv.is_some();
                        if adv_on {
                            ui.painter().rect_filled(ar, CornerRadius::same(5), pal.accent_soft());
                        } else if aresp.hovered() && can_search {
                            ui.painter().rect_filled(ar, CornerRadius::same(5), pal.surface3);
                        }
                        let c = if adv_on {
                            pal.accent
                        } else if aresp.hovered() && can_search {
                            pal.text
                        } else {
                            pal.subtle
                        };
                        crate::widgets::glyph(ui.painter(), ar.center(), 15.0, crate::dialogs::G_SEARCH, c);
                        want_adv = aresp.clicked();
                    }
                    if sresp.clicked() {
                        let on = !p.sub_mode;
                        let cfg = self.cfg.clone();
                        p.set_sub_mode(on, &cfg, &ctx);
                    }
                    // the search starts at a pause in the typing
                    if let Some(due) = p.search_due {
                        let now = Instant::now();
                        if now >= due {
                            p.run_sub_search(&ctx);
                        } else {
                            ui.ctx().request_repaint_after(due - now);
                        }
                    }
                    if p.filter_open {
                        // the search names the folder itself, as SynoFile's does ("Cerca in home")
                        let hint = if p.sub_mode {
                            let name = p.dir().and_then(|d| d.file_name()).map_or_else(|| p.loc.title(), |n| n.to_string_lossy().into_owned());
                            trf("Search in {}", &[&name])
                        } else {
                            tr("Filter").to_owned()
                        };
                        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(text_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
                        let edit = egui::TextEdit::singleline(&mut p.filter)
                            .id(id)
                            .frame(egui::Frame::NONE)
                            .margin(Vec2::ZERO)
                            .hint_text(crate::widgets::placeholder(&pal, &hint))
                            // the whole height of the box, the text in its middle: as the
                            // closed box's label and the icons on both sides
                            .min_size(text_rect.size())
                            .align(Align2::LEFT_CENTER)
                            .desired_width(text_rect.width())
                            .font(FontId::proportional(14.0));
                        let r = child.add(edit);
                        if p.filter_focus {
                            r.request_focus();
                            p.filter_focus = false;
                            // opened by typing a command's character: the caret after it
                            if p.filter.chars().count() == 1 {
                                let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(1))));
                                st.store(ui.ctx(), id);
                            }
                        }
                        if r.gained_focus() || r.clicked() {
                            events.push(Event::Focus);
                        }
                        let typed = p.filter.clone();
                        let mode = crate::fayt::FilterMode::parse(&typed);
                        if r.changed() {
                            p.jump_lit = 0;
                            if p.sub_mode {
                                // a command is not searched for
                                if mode.searches() {
                                    p.search_due = Some(Instant::now() + SEARCH_PAUSE);
                                }
                            } else {
                                let cfg = self.cfg.clone();
                                p.refresh(&cfg);
                                p.cursor = 0;
                            }
                        }
                        // an empty box closes when the focus leaves it, unless for its own icons
                        if r.lost_focus() && p.filter.is_empty() && !p.sub_mode && !ui.rect_contains_pointer(rect) {
                            p.filter_open = false;
                        }
                        // under the box: what a command does, the result of a sum, the folders of `]`
                        let open_list = focused_box || r.has_focus();
                        p.jump_lit = p.jump_lit.min(jumps.len().saturating_sub(1));
                        let note = match mode {
                            crate::fayt::FilterMode::Command(c) if !c.is_empty() => Some((tr("Run in terminal ⏎ · silently ⇧⏎").to_string(), false)),
                            crate::fayt::FilterMode::Command(_) => Some((tr("Type a command to run in this folder").to_string(), false)),
                            crate::fayt::FilterMode::Calc(e) => match crate::fayt::calc(e) {
                                Some(v) => Some((trf("= {}  · ⏎ copies it", &[&crate::fayt::show_number(v)]), false)),
                                None => Some((tr("Type a sum: + - * / and parentheses").to_string(), false)),
                            },
                            crate::fayt::FilterMode::Jump(_) if jumps.is_empty() => Some((tr("No folder matches").to_string(), false)),
                            crate::fayt::FilterMode::Regex(_) if bad => Some((tr("Not a valid regular expression").to_string(), true)),
                            _ => None,
                        };
                        let mut jump_to: Option<PathBuf> = None;
                        if open_list && let Some((text, err)) = &note {
                            filter_note(ui, &pal, id, rect, text, *err);
                        } else if open_list && !jumps.is_empty() {
                            jump_to = jump_list(ui, &pal, id, rect, &jumps, p.jump_lit);
                        }
                        // Enter: a command runs, `]` goes, a sum is copied, Ctrl+Enter selects
                        // what matches; otherwise it searches the subfolders at once, lighting the icon
                        let enter = (r.lost_focus() || r.has_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let mods = ui.input(|i| i.modifiers);
                        match mode {
                            crate::fayt::FilterMode::Command(c) if enter && !c.is_empty() => filter_act = Some(FilterAct::Run(c.to_string(), mods.shift)),
                            crate::fayt::FilterMode::Jump(_) if enter => jump_to = jumps.get(p.jump_lit).map(|(d, _)| d.clone()),
                            crate::fayt::FilterMode::Calc(e) if enter => {
                                if let Some(v) = crate::fayt::calc(e) {
                                    filter_act = Some(FilterAct::Copy(crate::fayt::show_number(v)));
                                }
                            }
                            m if enter && mods.command && m.filters() && !p.sub_mode => {
                                p.select_all();
                                p.filter.clear();
                                p.filter_open = false;
                                ui.memory_mut(|mem| mem.surrender_focus(id));
                                let cfg = self.cfg.clone();
                                p.refresh(&cfg);
                            }
                            m if enter && r.lost_focus() && m.searches() && p.can_search() => {
                                if p.sub_mode {
                                    p.run_sub_search(&ctx);
                                    p.filter_focus = true;
                                } else {
                                    let cfg = self.cfg.clone();
                                    p.set_sub_mode(true, &cfg, &ctx);
                                }
                            }
                            _ => {}
                        }
                        if let Some(d) = jump_to {
                            ui.memory_mut(|mem| mem.surrender_focus(id));
                            p.go(Loc::Dir(d), &ctx);
                        }
                        // closes the filter, as Esc does
                        let xr = Rect::from_center_size(Pos2::new(rect.right() - 13.0, rect.center().y), Vec2::splat(18.0));
                        let xresp = ui.interact(xr, id.with("clear"), Sense::click()).on_hover_text(tr("Close the filter (Esc)"));
                        if xresp.hovered() {
                            ui.painter().rect_filled(xr, CornerRadius::same(4), pal.surface3);
                        }
                        crate::widgets::glyph(ui.painter(), xr.center(), 12.0, G_CLOSE, if xresp.hovered() { pal.text } else { pal.subtle });
                        if xresp.clicked() && p.sub_mode {
                            p.set_search(None, &ctx);
                        } else if xresp.clicked() {
                            p.filter_open = false;
                            p.filter.clear();
                            let cfg = self.cfg.clone();
                            self.tabs[tab].panes[side].refresh(&cfg);
                        }
                    } else {
                        ui.painter().with_clip_rect(text_rect).text(
                            text_rect.left_center(),
                            Align2::LEFT_CENTER,
                            tr("Filter"),
                            FontId::proportional(14.0),
                            pal.subtle,
                        );
                        if resp.on_hover_text(tr("Filter (Ctrl+F)")).clicked() {
                            p.filter_open = true;
                            p.filter_focus = true;
                        }
                    }
                });
            });
        });
        if want_adv {
            self.tabs[tab].focus = side;
            self.open_adv_search();
        }
        if let Some(g) = want_group {
            let cfg = self.cfg.clone();
            self.tabs[tab].panes[side].set_group(g, &cfg);
        }
        if let Some(w) = want_over {
            let cfg = self.cfg.clone();
            let p = &mut self.tabs[tab].panes[side];
            match w {
                0 => p.set_view(ViewMode::List, &cfg, &ctx),
                1 => p.set_view(ViewMode::Grid, &cfg, &ctx),
                2 => p.set_view(ViewMode::Columns, &cfg, &ctx),
                _ => {
                    let f = !p.flat;
                    p.set_flat(f, &ctx);
                }
            }
        }
        if let Some(w) = want_new {
            self.cur = tab;
            self.tabs[tab].focus = side;
            match w {
                0 => self.new_folder(false),
                1 => self.new_folder(true),
                _ => self.new_tab_here(),
            }
        }
        if let Some(a) = filter_act {
            let p = &mut self.tabs[tab].panes[side];
            p.filter.clear();
            p.filter_open = false;
            let cfg = self.cfg.clone();
            p.refresh(&cfg);
            match a {
                FilterAct::Run(cmd, silent) => self.run_filter_command(tab, side, cmd, silent),
                FilterAct::Copy(text) => {
                    crate::clip::copy_text(&ctx, text.clone());
                    self.toast(trf("Copied {}", &[&text]), false);
                }
            }
        }
        if want_info {
            self.toggle_info();
        }
        if want_sidebar {
            self.toggle_sidebar();
        }
        if want_split {
            // as rynas: the pane whose button was clicked is the one that stays
            self.cur = tab;
            self.tabs[tab].focus = side;
            self.toggle_split();
            // the button of the right pane closes that very pane: nothing of it is left to draw
            if side >= self.tabs[tab].panes.len() {
                return events;
            }
        }
        if want_hidden {
            self.toggle_hidden();
        }
        if want_lock {
            self.cur = tab;
            self.toggle_lock();
        }
        if want_pair {
            self.open_paired(tab, side);
        }
        // any click in the path bar (filter, view buttons) makes this pane the focused one
        if ui.input(|i| i.pointer.any_pressed()) && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| bar.response.rect.contains(p)) {
            events.push(Event::Focus);
        }
        let line = ui.available_rect_before_wrap();
        ui.painter().hline(line.x_range(), line.top() + 0.5, Stroke::new(1.0, pal.border));
        // a folder to choose with its files shown: those greyed, as cut ones are
        let greyed = self.chooser_greyed();
        let mut dc = DrawCtx { cfg: &self.cfg, pal: &self.pal, thumbs: &mut self.thumbs, focused, cut: greyed.as_ref().unwrap_or(&self.cut_set) };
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

    /// The path as rynas's crumbs: a rounded field on the raised surface, each folder a
    /// button (muted, the last one bold in the text colour), a chevron between them, the
    /// first one with its icon; a click on the field types a path.
    fn crumbs(&mut self, ui: &mut egui::Ui, tab: usize, side: usize, width: f32, events: &mut Vec<Event>) {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        let split_focus = self.tabs[tab].panes.len() == 2 && self.tab().focus == side && tab == self.cur;
        let p = &self.tabs[tab].panes[side];
        // (label, path, icon of the first crumb)
        let mut parts: Vec<(String, PathBuf, Option<&str>)> = Vec::new();
        match &p.loc {
            Loc::Trash => parts.push((tr("Trash").into(), PathBuf::new(), Some(if self.trash_empty { G_TRASH_EMPTY } else { G_TRASH_FULL }))),
            Loc::Recent => parts.push((tr("Recent").into(), PathBuf::new(), Some(G_RECENT))),
            Loc::Dir(d) if crate::vfs::is_remote(d) => {
                if let Some((id, rest)) = crate::vfs::split(d) {
                    let mut acc = crate::conns::join(&id, &[]);
                    parts.push((crate::vfs::conn_name(d).unwrap_or_default(), acc.clone(), Some(G_NET)));
                    for s in rest {
                        acc.push(&s);
                        parts.push((s, acc.clone(), None));
                    }
                }
            }
            Loc::Dir(d) => {
                let home = fsx::home();
                let mut acc = PathBuf::new();
                let (start, rest) = if d.starts_with(&home) { (Some(home.clone()), d.strip_prefix(&home).unwrap().to_path_buf()) } else { (None, d.clone()) };
                if let Some(h) = start {
                    parts.push((tr("Home").into(), h.clone(), Some(G_HOME)));
                    acc = h;
                } else {
                    parts.push((tr("Root").into(), PathBuf::from("/"), Some(G_ROOT)));
                    acc.push("/");
                }
                for c in rest.components() {
                    let s = c.as_os_str().to_string_lossy().into_owned();
                    if s == "/" {
                        continue;
                    }
                    acc.push(&s);
                    parts.push((s, acc.clone(), None));
                }
            }
        }
        if let Some(q) = &p.search {
            parts.push((format!("\u{f0349} {q}"), PathBuf::new(), None));
        } else if p.flat {
            parts.push((tr("all files").into(), PathBuf::new(), None));
        }
        let (rect, bg) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
        ui.painter().rect(rect, CornerRadius::same(7), pal.surface2, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
        if split_focus {
            // the pane the keys go to, in two panes (rynas's inset accent line)
            let l = Rect::from_min_max(Pos2::new(rect.left() + 1.0, rect.bottom() - 3.0), Pos2::new(rect.right() - 1.0, rect.bottom() - 1.0));
            ui.painter().rect_filled(l, CornerRadius { nw: 0, ne: 0, sw: 6, se: 6 }, pal.accent);
        }
        if bg.clicked() {
            let p = &mut self.tabs[tab].panes[side];
            p.path_edit = Some(p.dir().map(crate::vfs::display).unwrap_or_default());
            events.push(Event::Focus);
            return;
        }
        let font = FontId::proportional(14.0);
        let bold = crate::widgets::bold(14.0);
        let last = parts.len() - 1;
        // what the navigation lock could not follow: muted at the field's end, its room
        // (up to 45 %) taken from the crumbs
        let notice = self.tabs[tab].panes[side].notice.clone();
        let small = FontId::proportional(12.0);
        let notice_w = notice.as_ref().map_or(0.0, |n| (ui.painter().layout_no_wrap(n.clone(), small.clone(), pal.subtle).size().x + 30.0).min(width * 0.45));
        let field_w = width;
        let width = width - notice_w;
        // a crumb's width: 6 px of padding each side, its icon (and a hand-picked one) and label
        let widths: Vec<f32> = parts
            .iter()
            .enumerate()
            .map(|(i, (s, p, icon))| {
                let f = if i == last { bold.clone() } else { font.clone() };
                let mut w = ui.painter().layout_no_wrap(s.clone(), f, pal.text).size().x + 12.0;
                if icon.is_some() || (!p.as_os_str().is_empty() && crate::iconpick::lookup(p, s).is_some()) {
                    w += CRUMB_ICON;
                }
                w
            })
            .collect();
        // from the right: the last crumbs that fit, a chevron (16 px) between them; the
        // folder shown is always there, its name cut short when even it does not fit
        let mut widths = widths;
        let mut first = parts.len();
        let mut used = 8.0;
        while first > 0 && used + widths[first - 1] + 24.0 < width {
            first -= 1;
            used += widths[first] + 16.0;
        }
        let mut labels: Vec<String> = parts.iter().map(|(s, _, _)| s.clone()).collect();
        if first == parts.len() {
            first = last;
            let room = (width - 8.0 - if last > 0 { 22.0 } else { 0.0 }).max(24.0);
            let extra = widths[last] - ui.painter().layout_no_wrap(labels[last].clone(), bold.clone(), pal.text).size().x;
            labels[last] = fit_font(ui, &labels[last], &bold, room - extra);
            widths[last] = room;
        }
        let mut x = rect.left() + 4.0;
        let mut go = None;
        if first > 0 {
            // the folders left out: a menu of them, the nearest first
            let r = Rect::from_min_size(Pos2::new(x, rect.top() + 3.0), Vec2::new(18.0, 24.0));
            let resp = ui.interact(r, ui.scope_id().with(("crumb-more", tab, side)), Sense::click()).on_hover_text(tr("Folders above"));
            if resp.hovered() {
                ui.painter().rect_filled(r, CornerRadius::same(5), pal.surface3);
            }
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "…", font.clone(), if resp.hovered() { pal.text } else { pal.subtle });
            egui::Popup::menu(&resp)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                .frame(
                    egui::Frame::menu(ui.style())
                        .fill(pal.surface2)
                        .corner_radius(CornerRadius::same(10))
                        .stroke(Stroke::new(1.0, pal.border_strong))
                        .inner_margin(egui::Margin::same(5)),
                )
                .show(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (label, path, _) in parts[..first].iter().rev() {
                        if path.as_os_str().is_empty() {
                            continue;
                        }
                        if crate::widgets::menu_row(ui, &pal, crate::icons::folder_glyph(label), label, "", false).clicked() {
                            go = Some(path.clone());
                        }
                    }
                });
            x += 22.0;
        }
        for (i, (_, path, icon)) in parts.iter().enumerate().skip(first) {
            let label = &labels[i];
            let w = widths[i];
            let r = Rect::from_min_size(Pos2::new(x, rect.top() + 3.0), Vec2::new(w, 24.0));
            let resp = ui.interact(r, ui.scope_id().with(("crumb", tab, side, i)), Sense::click());
            let drop_ok = !path.as_os_str().is_empty() && resp.dnd_hover_payload::<crate::pane::DragPayload>().is_some();
            if drop_ok {
                ui.painter().rect(r, CornerRadius::same(5), pal.accent_soft(), Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
            } else if resp.hovered() {
                ui.painter().rect_filled(r, CornerRadius::same(5), pal.surface3);
            }
            let color = if i == last || resp.hovered() { pal.text } else { pal.muted };
            let f = if i == last { bold.clone() } else { font.clone() };
            let picked = if path.as_os_str().is_empty() { None } else { crate::iconpick::lookup(path, label) };
            let glyph = match (picked, icon) {
                (Some((g, c)), _) => Some((g.or(*icon).unwrap_or_else(|| crate::icons::folder_glyph(label)), c.map(|c| c.color(&pal)).unwrap_or(pal.t_blue))),
                (None, Some(g)) => Some((*g, pal.t_blue)),
                _ => None,
            };
            let mut tx = r.left() + 6.0;
            if let Some((g, c)) = glyph {
                crate::widgets::glyph(ui.painter(), Pos2::new(tx + 7.0, r.center().y), 14.0, g, c);
                tx += CRUMB_ICON;
            }
            ui.painter().text(Pos2::new(tx, r.center().y), Align2::LEFT_CENTER, label, f, color);
            if label != &parts[i].0 {
                resp.clone().on_hover_text(&parts[i].0);
            }
            if resp.clicked() && !path.as_os_str().is_empty() {
                go = Some(path.clone());
            }
            if !path.as_os_str().is_empty() {
                crate::dnd::over(&resp, path);
            }
            if let Some(pl) = resp.dnd_release_payload::<crate::pane::DragPayload>()
                && !path.as_os_str().is_empty()
            {
                events.push(Event::Drop { target: path.clone(), paths: pl.paths.clone() });
            }
            x += w;
            if i < last {
                crate::widgets::glyph(ui.painter(), Pos2::new(x + 8.0, rect.center().y), 12.0, G_CHEVRON, pal.subtle);
                x += 16.0;
            }
        }
        if let Some(n) = notice {
            let r = Rect::from_min_max(Pos2::new(rect.left() + field_w - notice_w, rect.top()), Pos2::new(rect.right() - 8.0, rect.bottom()));
            crate::widgets::glyph(ui.painter(), Pos2::new(r.left() + 8.0, r.center().y), 12.0, "@unlock", pal.subtle);
            let text = fit_font(ui, &n, &small, r.width() - 22.0);
            ui.painter().text(Pos2::new(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, &text, small, pal.subtle);
            ui.interact(r, ui.scope_id().with(("lock-notice", tab, side)), Sense::hover()).on_hover_text(n);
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
        // rows that carry a value ("Paste (3)", "Extract to «x»"), by their English name
        let single_archive = entries.first().filter(|e| single && crate::icons::is_archive(&e.name)).map(|e| e.name.clone());
        let labels = self.menu_labels(single_archive.as_deref());
        let other_pane = self.other_pane_dir().is_some();
        // inside an archive: read-only, and folders come out by copying (rynas's menus.js)
        let arch = self.pane().dir().is_some_and(crate::arcfs::in_archive);
        // a file chooser leaves out what belongs to a file manager: other applications,
        // tabs, transfers, archives, tools
        let full = self.chooser.is_none();
        let close = std::cell::Cell::new(false);
        // the user's commands for this menu, and whether they can run here
        let on_items = target.is_some();
        let commands: Vec<(usize, String, String, String)> = if full && !in_trash {
            self.cfg
                .commands
                .iter()
                .enumerate()
                .filter(|(_, c)| if on_items { c.on_files } else { c.on_folder })
                .map(|(i, c)| (i, c.name.clone(), c.glyph(), crate::usercmd::parse_key(&c.key).map(crate::usercmd::key_text).unwrap_or_default()))
                .collect()
        } else {
            Vec::new()
        };
        let commands_run = self.pane().dir().is_some_and(crate::usercmd::runs_in);
        let mut run = None;
        // the keys of the main actions, as [keys] has them
        let km = |a: Action, default: &str| crate::usercmd::label(&self.cfg.keys, a, default);
        let (k_cut, k_copy, k_paste, k_rename) = (km(Action::Cut, "Ctrl+X"), km(Action::Copy, "Ctrl+C"), km(Action::Paste, "Ctrl+V"), km(Action::Rename, "F2"));
        let (k_folder, k_file, k_trash) = (km(Action::NewFolder, "F7"), km(Action::NewFile, "Shift+F7"), km(Action::Delete, "Del"));
        let (k_look, k_term) = (km(Action::QuickLook, "Space"), km(Action::Terminal, "F4"));
        let k_sync = km(Action::Sync, "Ctrl+Shift+Y");
        // the "Sort by" row of the empty space's menu: drawn with its submenu after the menu
        let mut sort_row = None;
        // the "Label" and "Rating" rows of an item's menu, drawn so too (marks.rs)
        let mut label_row = None;
        let mut rating_row = None;
        let area = egui::Area::new(egui::Id::unique("ctx-menu")).order(egui::Order::Foreground).fixed_pos(pos).constrain(true).show(ctx, |ui| {
            egui::Frame::menu(ui.style())
                .fill(pal.surface2)
                .corner_radius(CornerRadius::same(10))
                .stroke(egui::Stroke::new(1.0, pal.border_strong))
                .inner_margin(egui::Margin::same(5))
                .show(ui, |ui| {
                    ui.set_min_width(270.0);
                    ui.set_max_width(300.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    // rynas's menu rows: the row under the pointer filled with the selection
                    // colour, red ones for what deletes
                    // `user`: the icon of a user's command, whose name is drawn as it is
                    let row = |ui: &mut egui::Ui, label: &str, key: &str, danger: bool, user: Option<&str>| -> egui::Response {
                        let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width().clamp(270.0, 300.0), 30.0), egui::Sense::click());
                        let hot = r.hovered() && ui.is_enabled();
                        if hot {
                            let fill = if danger { pal.crit.gamma_multiply(0.18) } else { pal.sel };
                            ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
                        }
                        let fg = if danger { pal.crit } else { pal.text };
                        let icon = user.unwrap_or_else(|| menu_icon(label));
                        if !icon.is_empty() {
                            let ic = if danger {
                                pal.crit
                            } else if hot {
                                pal.text
                            } else {
                                pal.muted
                            };
                            crate::widgets::glyph(ui.painter(), rect.left_center() + Vec2::new(19.0, 0.0), 16.0, icon, ic);
                        }
                        // the label stays English for the icon and the colour: translated only here
                        let text = if user.is_some() { label } else { labels.get(label).map(String::as_str).unwrap_or_else(|| tr(label)) };
                        ui.painter().text(rect.left_center() + Vec2::new(36.0, 0.0), Align2::LEFT_CENTER, text, egui::FontId::proportional(14.0), fg);
                        if !key.is_empty() {
                            let kc = if hot { pal.muted } else { pal.subtle };
                            ui.painter().text(rect.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, key, egui::FontId::monospace(11.5), kc);
                        }
                        if r.clicked() {
                            close.set(true);
                        }
                        r
                    };
                    // separators only between rows: none first, last or twice (rynas's tidy menus)
                    let sep = std::cell::Cell::new(false);
                    let drawn = std::cell::Cell::new(false);
                    let flush = |ui: &mut egui::Ui| {
                        if sep.get() && drawn.get() {
                            ui.separator();
                        }
                        sep.set(false);
                    };
                    let item = |ui: &mut egui::Ui, label: &str, key: &str| -> bool {
                        flush(ui);
                        drawn.set(true);
                        let danger = label.starts_with("Delete") || label.starts_with("Move to trash") || label.starts_with("Empty the trash");
                        row(ui, label, key, danger, None).clicked()
                    };
                    // the user's commands, a group of their own; greyed where they cannot run
                    let user_items = |ui: &mut egui::Ui| -> Option<usize> {
                        let mut hit = None;
                        sep.set(true);
                        for (i, name, glyph, key) in &commands {
                            flush(ui);
                            drawn.set(true);
                            let r = ui.add_enabled_ui(commands_run, |ui| row(ui, name, key, false, Some(glyph))).inner;
                            if r.on_disabled_hover_text(tr("Commands run only in folders of this computer")).clicked() {
                                hit = Some(*i);
                            }
                        }
                        sep.set(true);
                        hit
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
                            sep.set(true);
                        }
                        // nothing in it: the row is there, disabled
                        let any = !self.pane().entries.is_empty();
                        if ui.add_enabled_ui(any, |ui| item(ui, "Empty the trash", "")).inner && any {
                            self.dialog = Dialog::ConfirmEmptyTrash;
                        }
                        return;
                    }
                    let remote = self.pane().dir().is_some_and(crate::vfs::is_remote);
                    if let Some(t) = &target {
                        let is_dir = if remote || arch { entries.iter().any(|e| &e.path == t && e.is_dir_like()) } else { t.is_dir() };
                        // an archive that opens as a folder
                        let enter = single && entries.iter().any(|e| &e.path == t && crate::arcfs::browsable(e));
                        if !single {
                            // rynas's title row: how many items the rows act on
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                ui.label(RichText::new(trf("{} items selected", &[&entries.len()])).size(12.0).strong().color(pal.subtle));
                            });
                            ui.add_space(3.0);
                        }
                        if item(ui, "Open", "Enter") {
                            self.open_selection();
                        }
                        if full && (is_dir || enter) && single && item(ui, "Open in new tab", "Ctrl+Enter") {
                            crate::arcfs::remember(t);
                            self.add_tab(Loc::Dir(t.clone()), None);
                        }
                        if full && is_dir && single && other_pane && item(ui, "Open in the other pane", "") {
                            self.open_in_other_pane(t.clone());
                        }
                        if full && !is_dir && item(ui, "Open with…", "") {
                            let files = self.pane().targets();
                            self.open_with(files);
                        }
                        if full && !is_dir && single && !arch && item(ui, "Edit", "") {
                            self.edit_file(t.clone());
                        }
                        if item(ui, "Quick preview", &k_look) {
                            self.preview = Some(crate::preview::Preview::open(t.clone(), pal.dark, ctx));
                        }
                        // the order shared with rynas and SynoFile: open, clipboard, transfer,
                        // organise, tools, deletion, properties last
                        sep.set(true);
                        if !arch && item(ui, "Cut", &k_cut) {
                            self.set_clip(true);
                        }
                        if item(ui, "Copy", &k_copy) {
                            self.set_clip(false);
                        }
                        if is_dir && single && !arch && item(ui, "Paste into folder", "") {
                            self.paste(Some(t.clone()), false);
                        }
                        sep.set(true);
                        if full && self.other_pane_dir().is_some() {
                            if item(ui, "Copy to other pane", "F5") {
                                self.send_to_other_pane(Op::Copy, false);
                            }
                            if !arch && item(ui, "Move to other pane", "F6") {
                                self.send_to_other_pane(Op::Move, false);
                            }
                        } else if full {
                            if item(ui, "Copy to…", "F5") {
                                self.send_to_other_pane(Op::Copy, false);
                            }
                            if !arch && item(ui, "Move to…", "F6") {
                                self.send_to_other_pane(Op::Move, false);
                            }
                        }
                        // out of an archive a copy is an extraction: nothing to verify
                        if full && !arch && item(ui, "Copy with verification to…", "Shift+F5") {
                            self.send_to_other_pane(Op::Copy, true);
                        }
                        if full && !arch && item(ui, "Move with verification to…", "Shift+F6") {
                            self.send_to_other_pane(Op::Move, true);
                        }
                        // with two panes, a folder of one's own choosing still
                        if full && other_pane && item(ui, "Choose folder…", "") {
                            self.choose_folder(Op::Copy);
                        }
                        sep.set(true);
                        if !arch && item(ui, if single { "Rename…" } else { "Rename all…" }, &k_rename) {
                            self.start_rename();
                        }
                        if full && !remote && !arch && item(ui, "Compress…", "Ctrl+E") {
                            self.compress_selection();
                        }
                        if full && any_archive && !remote && !arch {
                            if item(ui, "Extract to folder", "") {
                                self.extract_selection(true);
                            }
                            if item(ui, "Extract here", "") {
                                self.extract_selection(false);
                            }
                        }
                        if is_dir && single {
                            if item(ui, if self.is_favorite(t) { "Remove from favorites" } else { "Add to favorites" }, "") {
                                self.toggle_favorite(t.clone());
                            }
                            if full && !arch && item(ui, "Change icon…", "") {
                                self.pick_icon(t.clone(), Rect::from_min_size(pos, Vec2::ZERO));
                            }
                        }
                        // colour labels, tags and rating: local files only (marks.rs)
                        if full {
                            if entries.iter().all(crate::marks::markable) {
                                flush(ui);
                                drawn.set(true);
                                let w = ui.available_width().clamp(270.0, 300.0);
                                label_row = Some(ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::hover()).0);
                                if item(ui, "Tags…", "") {
                                    self.edit_tags();
                                }
                                rating_row = Some(ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::hover()).0);
                            } else {
                                for l in ["Label", "Tags…", "Rating"] {
                                    let tip = tr("Labels and tags work on local files only");
                                    ui.add_enabled_ui(false, |ui| item(ui, l, "")).response.on_hover_text(tip).on_disabled_hover_text(tip);
                                }
                            }
                        }
                        sep.set(true);
                        let dirs: Vec<PathBuf> = entries.iter().filter(|e| e.is_dir_like()).map(|e| e.path.clone()).collect();
                        if !dirs.is_empty() && item(ui, "Compute size", "") {
                            let paths = self.pane().targets();
                            self.compute_sizes(Some(paths));
                        }
                        if full && is_dir && single && !arch {
                            if !remote && item(ui, "Analyze space", "") {
                                self.space_of(t.clone());
                            }
                            if item(ui, "Find duplicates…", "") {
                                self.find_duplicates(t.clone());
                            }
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
                        let mtp = crate::vfs::split(t).and_then(|(id, _)| crate::vfs::connection(&id)).is_some_and(|c| c.kind == crate::conns::Kind::Mtp);
                        if full && is_dir && single && !arch && !mtp && item(ui, "Open terminal here", "") {
                            let t = t.clone();
                            self.terminal_at(&t);
                        }
                        run = user_items(ui);
                        if !arch {
                            sep.set(true);
                            if !remote && item(ui, "Move to trash", &k_trash) {
                                self.trash_selection(false);
                            }
                            if item(ui, "Delete permanently", "Shift+Del") {
                                self.trash_selection(true);
                            }
                        }
                        sep.set(true);
                        if item(ui, "Properties", "Ctrl+I") {
                            self.cfg.info_panel = true;
                        }
                    } else {
                        // an archive: nothing is made or pasted
                        if !arch {
                            if item(ui, "New folder…", &k_folder) {
                                self.new_folder(false);
                            }
                            if item(ui, "New file…", &k_file) {
                                self.new_folder(true);
                            }
                            if item(ui, "Paste", &k_paste) {
                                self.paste(None, false);
                            }
                            if item(ui, "Paste with verification", "Ctrl+Shift+V") {
                                self.paste(None, true);
                            }
                            sep.set(true);
                        }
                        if item(ui, "Select all", "Ctrl+A") {
                            self.pane_mut().select_all();
                        }
                        if item(ui, "Invert selection", "Ctrl+Shift+I") {
                            self.pane_mut().invert_selection();
                        }
                        if item(ui, "Select by pattern…", "+") {
                            self.dialog = Dialog::SelectPattern { add: true, pattern: "*".into(), fresh: true };
                        }
                        sep.set(true);
                        flush(ui);
                        drawn.set(true);
                        sort_row = Some(ui.allocate_exact_size(Vec2::new(ui.available_width().clamp(270.0, 300.0), 30.0), Sense::hover()).0);
                        if item(ui, "Compute folder sizes", "") {
                            self.compute_sizes(None);
                        }
                        sep.set(true);
                        let mtp = self
                            .pane()
                            .dir()
                            .and_then(crate::vfs::split)
                            .and_then(|(id, _)| crate::vfs::connection(&id))
                            .is_some_and(|c| c.kind == crate::conns::Kind::Mtp);
                        if full && !mtp && !arch && item(ui, "Open terminal here", &k_term) {
                            self.terminal_here();
                        }
                        if let Some(d) = self.pane().dir().map(Path::to_path_buf) {
                            if full && !remote && !arch && item(ui, "Analyze space", "") {
                                self.space_of(d.clone());
                            }
                            if d.parent().is_some() && item(ui, "Copy folder path", "") {
                                self.copy_folder_path();
                            }
                            if full && !arch && item(ui, "Find duplicates…", "") {
                                self.find_duplicates(d.clone());
                            }
                            if item(ui, if self.is_favorite(&d) { "Remove from favorites" } else { "Add to favorites" }, "Ctrl+D") {
                                self.toggle_favorite(d);
                            }
                        }
                        // always offered: when it cannot start, a toast says why
                        if full && item(ui, "Synchronize folders…", &k_sync) {
                            self.start_sync();
                        }
                        if item(ui, if self.cfg.show_hidden { "Hide hidden files" } else { "Show hidden files" }, "Ctrl+H") {
                            self.toggle_hidden();
                        }
                        if item(ui, "Reload", "Ctrl+R") {
                            let c = ctx.clone();
                            self.pane_mut().reload(&c);
                        }
                        run = user_items(ui);
                    }
                });
        });
        if let Some(i) = run {
            self.run_command(i, on_items);
        }
        let mut close = close.get();
        if let Some(r) = sort_row
            && self.sort_row(ctx, r)
        {
            close = true;
        }
        if let Some(r) = label_row
            && self.label_row(ctx, r)
        {
            close = true;
        }
        if let Some(r) = rating_row
            && self.rating_row(ctx, r)
        {
            close = true;
        }
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
            && opened.elapsed() > Duration::from_millis(150)
            && !area.response.rect.contains(ctx.input(|i| i.pointer.interact_pos().unwrap_or_default()))
            && !self.over_sort_submenu(ctx)
            && !crate::marks::over_submenu(ctx);
        if close || clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ctx_menu = None;
            crate::views::close_sort_submenu(ctx);
            crate::marks::close_submenus(ctx);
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
        // rynas's toasts: at the bottom in the middle, the raised surface, a strong border (red
        // for an error, with its icon), 10 px corners and the popup shadow
        egui::Area::new(egui::Id::unique("toasts")).order(egui::Order::Tooltip).anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -16.0)).show(ctx, |ui| {
            ui.set_max_width((rect.width() * 0.8).min(560.0));
            ui.spacing_mut().item_spacing.y = 8.0;
            for t in self.toasts.iter().rev().take(4) {
                egui::Frame::NONE
                    .fill(pal.surface3)
                    .stroke(Stroke::new(1.0, if t.error { pal.crit } else { pal.border_strong }))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin { left: 14, right: 12, top: 9, bottom: 9 })
                    .shadow(egui::Shadow { offset: [0, 10], blur: 40, spread: 0, color: Color32::from_black_alpha(if pal.dark { 140 } else { 46 }) })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            if t.error {
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                crate::widgets::glyph(ui.painter(), r.center(), 16.0, "@x", pal.crit);
                            }
                            ui.add(egui::Label::new(RichText::new(&t.text).size(14.0).color(pal.text)).wrap());
                        });
                    });
            }
        });
    }

    /// What letting go of the files dragged over a folder would do, as Folio says it: at the
    /// bottom of the pane, painted only (nothing under the pointer changes).
    pub fn draw_drop_hint(&mut self, ctx: &egui::Context) {
        let payload = egui::DragAndDrop::payload::<crate::pane::DragPayload>(ctx);
        let (Some(p), Some(target)) = (payload, crate::dnd::target(ctx)) else {
            self.drop_hint = None;
            return;
        };
        let mods = ctx.input(|i| i.modifiers);
        // worked out once for each place and key held: it looks at the drives
        if !self.drop_hint.as_ref().is_some_and(|h| std::sync::Arc::ptr_eq(&h.0, &p) && h.1 == target && h.2 == mods) {
            let text = self.drop_text(&target, &p.paths, mods);
            self.drop_hint = Some((p, target, mods, text));
        }
        let Some((_, _, _, Some(text))) = &self.drop_hint else { return };
        let pos = ctx.input(|i| i.pointer.latest_pos());
        let under = pos.and_then(|p| self.pane_rects.iter().find(|(_, r)| r.contains(p)));
        let Some((_, pane)) = under.or(self.pane_rects.first()) else { return };
        let pal = &self.pal;
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("drop-hint")));
        let galley = painter.layout_no_wrap(text.clone(), FontId::proportional(14.0), pal.text);
        // above the toasts when there are some
        let up = if self.toasts.is_empty() { 24.0 } else { 72.0 };
        let size = galley.size() + Vec2::new(28.0, 14.0);
        let r = Rect::from_center_size(Pos2::new(pane.center().x, pane.bottom() - up - size.y / 2.0), size);
        painter.rect(r, CornerRadius::same(10), pal.surface3, Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
        painter.galley(r.min + Vec2::new(14.0, 7.0), galley, pal.text);
    }

    pub fn draw_space(&mut self, ctx: &egui::Context) {
        let Some(sp) = &mut self.space else { return };
        let pal = self.pal;
        let mut open = sp.open;
        let mut action = crate::space::SpaceAction::None;
        egui::Window::new(tr("Space analysis"))
            .id(egui::Id::unique("space-analysis"))
            .title_bar(false)
            .frame(crate::widgets::win_frame(&pal))
            .default_size([640.0, 640.0])
            .collapsible(false)
            .show(ctx, |ui| {
                if crate::widgets::window_head(ui, &pal, "@pie", tr("Space analysis"), crate::widgets::Tone::Accent, true) {
                    open = false;
                }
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
            use crate::widgets::{self, Btn, Tone};
            let pal = self.pal;
            let mut close = false;
            let modal = widgets::modal(ctx, egui::Id::unique("about"), &pal, 460.0, |ui| {
                widgets::head(ui, &pal, "@info", &format!("ryfile {}", env!("CARGO_PKG_VERSION")), Tone::Accent);
                widgets::body(ui, |ui| {
                    widgets::para(ui, &pal, tr("A fast file manager for the Linux desktop, in pure Rust."));
                    widgets::para(ui, &pal, tr("The desktop sibling of the rynas file manager."));
                    ui.add_space(4.0);
                    for url in ["https://github.com/rylos/ryfile", "https://github.com/rylos/rynas"] {
                        if widgets::link(ui, &pal, url).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                    ui.add_space(10.0);
                    widgets::hint(ui, &pal, tr("AGPL-3.0-or-later · icons and colours from eza (MIT)"));
                });
                widgets::foot(ui, |_| {}, |ui| close = widgets::button(ui, &pal, tr("Close"), Btn::Primary).clicked());
            });
            if close || modal.should_close() {
                self.about_open = false;
            }
        }
        self.draw_settings_window(ctx);
    }
}

/// The keyboard help: group titles and descriptions are translated where they are drawn.
pub(crate) const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Navigate",
        &[
            ("Enter", "Open"),
            ("Backspace, Alt+↑, ←", "Parent folder"),
            ("→ / ←", "Open / close the folder in place (list); in columns, go in / up"),
            ("Alt+← / Alt+→", "Back / forward"),
            ("Ctrl+L", "Type a path"),
            ("/, Ctrl+F", "Filter the folder (fuzzy); Enter searches the subfolders"),
            ("tag:name", "In the filter: the items with that tag"),
            ("Letters", "Jump to the name starting like this"),
            ("j k h l, gg, G", "Vim keys (if on)"),
            ("Ctrl+Shift+F", "Flat view: every file of the subfolders"),
            ("Ctrl+Alt+F", "Advanced search: name, text inside, size, date"),
            ("Space", "Quick preview"),
            ("Ctrl+1 / 2 / 3", "List / grid / columns"),
        ],
    ),
    (
        "Tabs and panes",
        &[
            ("Ctrl+T / Ctrl+W", "New tab / close tab"),
            ("Ctrl+Shift+T", "Reopen the closed tab"),
            ("Ctrl+Tab", "Last used tab; hold Ctrl for the list"),
            ("Ctrl+PgDn / PgUp, Alt+1…9", "Next / previous tab, tab number"),
            ("F3", "Dual pane"),
            ("Ctrl+Shift+L", "Navigation lock: the other pane follows"),
            ("Ctrl+Shift+Y", "Synchronize the folders of the two panes"),
            ("Tab", "The other pane"),
            ("Ctrl+B / Ctrl+I", "Sidebar / info panel"),
        ],
    ),
    (
        "Select",
        &[
            ("Ctrl+A", "Select all"),
            ("Ctrl+Shift+I", "Invert the selection"),
            ("Insert, Ctrl+Space", "Select and move on"),
            ("+ / -", "Select / deselect by pattern (*.mkv; *.srt)"),
            ("Ctrl+Shift+D", "Select the differences between the panes"),
        ],
    ),
    (
        "Act",
        &[
            ("Ctrl+C / X / V", "Copy / cut / paste (shared with the other file managers)"),
            ("Ctrl+Shift+V", "Paste with verification"),
            ("F5 / F6", "Copy / move to the other pane"),
            ("Shift+F5 / Shift+F6", "… with verification"),
            ("F2", "Rename; with several items, batch rename"),
            ("F7, Ctrl+Shift+N", "New folder"),
            ("Shift+F7", "New file"),
            ("Delete / Shift+Delete", "Move to trash / delete permanently"),
            ("Ctrl+Z", "Undo"),
            ("Ctrl+E", "Compress"),
            ("Ctrl+Shift+C", "Copy the paths as text"),
            ("Ctrl+D", "Add the folder to the favorites"),
            ("Ctrl+Alt+1…7 / Ctrl+Alt+0", "Colour label on or off / no label"),
            ("F4", "Terminal here"),
            ("Drag", "Move on the same drive, copy to another; Ctrl copies, Shift moves, Alt asks"),
        ],
    ),
    ("Window", &[("Ctrl+J", "Transfers"), ("Ctrl+, ", "Settings"), ("Ctrl+= / - / 0", "Interface size"), ("F1, ?", "This help")]),
];

/// The context menu rows and their icons (the glyphs rynas's menus show). The rows are
/// named by their English label, translated only where the row is drawn.
pub(crate) const MENU_ICONS: &[(&str, &str)] = &[
    ("Open", "@forward"),
    ("Open in new tab", "@plus"),
    ("Open in the other pane", "@split"),
    ("Open with…", "@external"),
    ("Edit", "@rename"),
    ("Quick preview", "@eye"),
    ("Cut", "@cut"),
    ("Copy", "@copy"),
    ("Copy to other pane", "@copy"),
    ("Copy to…", "@copy"),
    ("Paste", "@paste"),
    ("Paste into folder", "@paste"),
    ("Paste with verification", "@shield"),
    ("Move to other pane", "@move"),
    ("Move to…", "@move"),
    ("Choose folder…", "@move"),
    ("Copy path", "@link"),
    ("Copy folder path", "@link"),
    ("Rename…", "@rename"),
    ("Rename all…", "@rename"),
    ("Compress…", "@archive"),
    ("Copy with verification to…", "@shield"),
    ("Move with verification to…", "@shield"),
    ("Copy network path", "@link"),
    ("Copy smb:// address", "@link"),
    ("Find duplicates…", "@copy"),
    ("Synchronize folders…", "@refresh"),
    ("Extract here", "@archive"),
    ("Extract to folder", "@archive"),
    ("Add to favorites", "@star"),
    ("Remove from favorites", "@star"),
    ("Analyze space", "@pie"),
    ("Compute size", "@drive"),
    ("Change icon…", "@palette"),
    ("Label", "@tag"),
    ("Tags…", "@hash"),
    ("Rating", "@star"),
    ("Open terminal here", "\u{f018d}"),
    ("Properties", "@info"),
    ("Move to trash", "@trash"),
    ("Delete permanently", "@trash"),
    ("Empty the trash", "@trash"),
    ("Restore", "@undo"),
    ("New folder…", "@folderPlus"),
    ("New file…", "@file"),
    ("Select all", "\u{f0486}"),
    ("Invert selection", "\u{f0487}"),
    ("Sort by", "@sort"),
    ("Compute folder sizes", "@drive"),
    ("Select by pattern…", "@filter"),
    ("Show hidden files", "@eye"),
    ("Hide hidden files", "@eyeOff"),
    ("Reload", "@refresh"),
];

/// The icon of a context menu row, by its English label.
/// Where the path field's keys for completion wait (Tab, the arrows), taken from egui's
/// input before it moves the keyboard elsewhere with them (`raw_input_hook`).
pub fn path_keys_id() -> egui::Id {
    egui::Id::unique("path-keys")
}

/// Set when a path is begun by typing `/` or `~` in a file chooser's pane: the field opens
/// with the caret at its end, not with the text selected.
pub fn path_typed_id() -> egui::Id {
    egui::Id::unique("path-typed")
}

/// The path field at the last frame: (the frame, it has the keyboard, the list of names is
/// shown).
pub fn path_state_id() -> egui::Id {
    egui::Id::unique("path-state")
}

/// What the filter box's Enter asks of the app (fayt.rs).
enum FilterAct {
    /// a command, and whether silently
    Run(String, bool),
    /// a result of the calculator
    Copy(String),
}

/// A line under the filter box: what a command does, a sum's result, an error in red.
fn filter_note(ui: &egui::Ui, pal: &crate::theme::Palette, id: egui::Id, field: Rect, text: &str, err: bool) {
    egui::Area::new(id.with("note")).order(egui::Order::Foreground).fixed_pos(field.left_bottom() + Vec2::new(0.0, 4.0)).show(ui.ctx(), |ui| {
        egui::Frame::menu(ui.style())
            .fill(pal.surface2)
            .corner_radius(CornerRadius::same(8))
            .stroke(Stroke::new(1.0, if err { pal.crit } else { pal.border_strong }))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.label(RichText::new(text).size(13.0).color(if err { pal.crit } else { pal.muted }));
            });
    });
}

/// The folders `]` offers under the filter box, the one lit by the arrows filled; returns
/// the one pressed.
fn jump_list(ui: &egui::Ui, pal: &crate::theme::Palette, id: egui::Id, field: Rect, jumps: &[(PathBuf, crate::fayt::Source)], lit: usize) -> Option<PathBuf> {
    let mut picked = None;
    let w = field.width().clamp(320.0, 520.0);
    egui::Area::new(id.with("jump")).order(egui::Order::Foreground).fixed_pos(field.left_bottom() + Vec2::new(0.0, 4.0)).constrain(true).show(ui.ctx(), |ui| {
        egui::Frame::menu(ui.style())
            .fill(pal.surface2)
            .corner_radius(CornerRadius::same(10))
            .stroke(Stroke::new(1.0, pal.border_strong))
            .inner_margin(egui::Margin::same(5))
            .show(ui, |ui| {
                ui.set_width(w - 10.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (i, (path, src)) in jumps.iter().enumerate() {
                    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
                    let on = lit == i;
                    if on || r.hovered() {
                        ui.painter().rect_filled(rect, CornerRadius::same(6), if on { pal.sel } else { pal.surface3 });
                    }
                    let (glyph, color) = match src {
                        crate::fayt::Source::Favorite => (G_STAR, pal.warn),
                        crate::fayt::Source::Recent => (G_RECENT, pal.muted),
                        crate::fayt::Source::Subfolder => (G_FOLDER, pal.t_blue),
                    };
                    crate::widgets::glyph(ui.painter(), rect.left_center() + Vec2::new(16.0, 0.0), 15.0, glyph, color);
                    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                    let font = FontId::proportional(14.0);
                    let painter = ui.painter().with_clip_rect(rect.shrink(2.0));
                    let nr = painter.text(rect.left_center() + Vec2::new(32.0, 0.0), Align2::LEFT_CENTER, &name, font, pal.text);
                    let parent = path.parent().map(fsx::tilde).unwrap_or_default();
                    painter.text(nr.right_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, parent, FontId::proportional(12.0), pal.subtle);
                    if r.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
                        picked = Some(path.clone());
                    }
                }
            });
    });
    picked
}

/// The list of names under the path field (pathcomplete.rs): a folder or file icon, the
/// name, the one lit by the arrows filled. Returns the one pressed, and where the list is.
fn complete_list(
    ui: &egui::Ui,
    pal: &crate::theme::Palette,
    id: egui::Id,
    field: Rect,
    cands: &crate::pathcomplete::Candidates,
    lit: Option<usize>,
) -> (Option<usize>, Rect) {
    let mut picked = None;
    let w = field.width().clamp(220.0, 520.0);
    let area = egui::Area::new(id.with("complete")).order(egui::Order::Foreground).fixed_pos(field.left_bottom() + Vec2::new(0.0, 4.0)).show(ui.ctx(), |ui| {
        egui::Frame::menu(ui.style())
            .fill(pal.surface2)
            .corner_radius(CornerRadius::same(10))
            .stroke(Stroke::new(1.0, pal.border_strong))
            .inner_margin(egui::Margin::same(5))
            .show(ui, |ui| {
                ui.set_width(w - 10.0);
                egui::ScrollArea::vertical().max_height(28.0 * 10.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, (name, dir)) in cands.items.iter().enumerate() {
                        let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
                        let on = lit == Some(i);
                        if on || r.hovered() {
                            ui.painter().rect_filled(rect, CornerRadius::same(6), if on { pal.sel } else { pal.surface3 });
                        }
                        if on {
                            r.scroll_to_me(None);
                        }
                        let glyph = if *dir { G_FOLDER } else { "@file" };
                        crate::widgets::glyph(ui.painter(), rect.left_center() + Vec2::new(16.0, 0.0), 15.0, glyph, if *dir { pal.t_blue } else { pal.muted });
                        let label = if *dir { format!("{name}/") } else { name.clone() };
                        ui.painter().with_clip_rect(rect.shrink(2.0)).text(
                            rect.left_center() + Vec2::new(32.0, 0.0),
                            Align2::LEFT_CENTER,
                            label,
                            FontId::monospace(13.0),
                            pal.text,
                        );
                        if r.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
                            picked = Some(i);
                        }
                    }
                });
            });
    });
    (picked, area.response.rect)
}

/// The frame of rynas's menus.
pub fn menu_frame(ui: &egui::Ui, pal: &crate::theme::Palette) -> egui::Frame {
    egui::Frame::menu(ui.style())
        .fill(pal.surface2)
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, pal.border_strong))
        .inner_margin(egui::Margin::same(5))
}

impl App {
    /// The Layouts submenu of the main menu: save the tabs under a name, bring back the
    /// tabs before the last layout, the layouts (a click opens one; rename and delete on
    /// their right).
    fn layouts_menu(&mut self, ui: &mut egui::Ui) {
        use crate::widgets::{menu_row, menu_sep};
        let pal = self.pal;
        ui.set_min_width(240.0);
        if menu_row(ui, &pal, "@save", tr("Save layout…"), "", false).clicked() {
            self.dialog = Dialog::SaveLayout { name: String::new(), fresh: true };
        }
        if self.cfg.layout_before.is_some() && menu_row(ui, &pal, "@undo", tr("Reopen previous tabs"), "", false).clicked() {
            self.reopen_before_layout();
        }
        if self.cfg.layouts.is_empty() {
            return;
        }
        menu_sep(ui, &pal);
        let mut open = None;
        for (i, l) in self.cfg.layouts.iter().enumerate() {
            // the blank key keeps room for the two buttons on the right
            let r = menu_row(ui, &pal, "@layers", &l.name, "        ", false);
            let del_r = Rect::from_center_size(r.rect.right_center() - Vec2::new(16.0, 0.0), Vec2::splat(22.0));
            let ren_r = del_r.translate(Vec2::new(-26.0, 0.0));
            let ren = ui.interact(ren_r, ui.scope_id().with(("layout-rename", i)), Sense::click());
            let del = ui.interact(del_r, ui.scope_id().with(("layout-delete", i)), Sense::click());
            let hot = r.hovered() || ren.hovered() || del.hovered();
            for (b, rect, g) in [(&ren, ren_r, "@rename"), (&del, del_r, "@trash")] {
                if b.hovered() {
                    ui.painter().rect_filled(rect, CornerRadius::same(5), pal.surface3);
                }
                if hot {
                    crate::widgets::glyph(ui.painter(), rect.center(), 14.0, g, if b.hovered() { pal.text } else { pal.muted });
                }
            }
            if ren.clicked() {
                self.dialog = Dialog::RenameLayout { old: l.name.clone(), name: l.name.clone(), fresh: true };
            } else if del.clicked() {
                self.dialog = Dialog::DeleteLayout { name: l.name.clone() };
            } else if r.clicked() {
                open = Some(l.clone());
            }
            ren.on_hover_text(tr("Rename…"));
            del.on_hover_text(tr("Delete"));
            r.on_hover_text(plural(l.tabs.len(), "tab", "tabs"));
        }
        if let Some(l) = open {
            self.open_layout(l);
        }
    }

    /// Ctrl+Tab's list of the tabs, last used first, in the middle of the window while Ctrl
    /// is held; a click on a row shows that tab.
    pub fn draw_switcher(&mut self, ctx: &egui::Context) {
        let Some(sw) = &self.switcher else { return };
        let pal = self.pal;
        let rows: Vec<(usize, &'static str, Color32, String, bool)> = sw
            .order
            .iter()
            .enumerate()
            .filter_map(|(k, id)| {
                let i = self.tabs.iter().position(|t| t.id == *id)?;
                let (g, tint) = self.tab_icon(i);
                let t = &self.tabs[i];
                let mut title = t.pane().title();
                if let Some(s) = t.pane().loc.server() {
                    title.push_str(&format!(" · {s}"));
                }
                Some((k, g, tint, title, t.pinned))
            })
            .collect();
        let sel = sw.sel;
        let mut pick = None;
        egui::Area::new(egui::Id::unique("tab-switcher")).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            menu_frame(ui, &pal).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.set_min_width(300.0);
                for (k, g, tint, title, pinned) in rows {
                    let font = FontId::proportional(14.0);
                    let w = (36.0 + ui.painter().layout_no_wrap(title.clone(), font.clone(), pal.text).size().x + 34.0).clamp(300.0, 520.0);
                    let (rect, r) = ui.allocate_exact_size(Vec2::new(w.max(ui.min_rect().width()), 30.0), Sense::click());
                    if k == sel || r.hovered() {
                        ui.painter().rect_filled(rect, CornerRadius::same(6), if k == sel { pal.sel } else { pal.surface3 });
                    }
                    crate::widgets::glyph(ui.painter(), rect.left_center() + Vec2::new(19.0, 0.0), 15.0, g, tint);
                    let text = fit_font(ui, &title, &font, rect.width() - 36.0 - 30.0);
                    ui.painter().text(rect.left_center() + Vec2::new(36.0, 0.0), Align2::LEFT_CENTER, text, font, if k == sel { pal.text } else { pal.muted });
                    if pinned {
                        crate::widgets::glyph(ui.painter(), rect.right_center() - Vec2::new(14.0, 0.0), 13.0, G_PIN, pal.subtle);
                    }
                    if r.clicked() {
                        pick = Some(k);
                    }
                }
            });
        });
        if let Some(k) = pick
            && let Some(sw) = &mut self.switcher
        {
            sw.sel = k;
            let id = sw.order[k];
            self.switcher = None;
            if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                self.cur = i;
            }
        }
    }
}

fn menu_icon(label: &str) -> &'static str {
    MENU_ICONS.iter().find(|(l, _)| *l == label).map(|(_, g)| *g).unwrap_or("")
}

/// The payload of a tab dragged along the tab bar: its index.
struct TabDrag(usize);

/// Whether the window shows without a title bar: a tiling compositor draws none (Hyprland,
/// sway, niri, river…), so ryfile puts its own close button in the tab bar.
fn bare_window() -> bool {
    static BARE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *BARE.get_or_init(|| {
        let env = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
        if env("HYPRLAND_INSTANCE_SIGNATURE") || env("SWAYSOCK") || env("NIRI_SOCKET") {
            return true;
        }
        let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
        ["hyprland", "sway", "niri", "river", "qtile", "i3", "dwl", "mango"].iter().any(|d| desk.split(':').any(|x| x == *d))
    })
}

/// A text cut short with an ellipsis to fit `width` in `font`.
fn fit_font(ui: &egui::Ui, text: &str, font: &FontId, width: f32) -> String {
    let w = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), Color32::PLACEHOLDER).size().x;
    if w(text) <= width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if w(&t) <= width { lo = mid } else { hi = mid - 1 }
    }
    chars[..lo].iter().collect::<String>().trim_end().to_string() + "…"
}

#[cfg(test)]
mod tab_tests {
    #[test]
    fn the_server_is_told_where_there_is_room() {
        let w = super::tab_widths;
        assert_eq!(w(&[120.0, 100.0], &[0.0, 60.0], 400.0), (vec![120.0, 160.0], vec![false, true]));
        // not enough for all: the names alone
        assert_eq!(w(&[120.0, 100.0], &[0.0, 60.0], 250.0), (vec![120.0, 100.0], vec![false, false]));
        // a long name keeps the tab to itself
        assert_eq!(w(&[260.0], &[60.0], 900.0), (vec![260.0], vec![false]));
    }
}
