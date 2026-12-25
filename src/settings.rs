//! The settings window, laid out as rynas's: a side navigation (Appearance, List, Behavior,
//! Transfers, Shortcuts), rows with a label and a small hint on the left and the control on
//! the right, a line between rows; "Reset to defaults" and "Done" at the foot.

use crate::app::App;
use crate::config::{Config, Conflict, Density, NewTabIn, StartIn, TextSize, ThemeChoice};
use crate::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, RichText, Sense, Stroke, StrokeKind, Vec2};
use crate::i18n::{mark, tr, trf};
use crate::theme::Palette;
use crate::usercmd;
use crate::widgets::{self, Btn};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Page {
    #[default]
    Look,
    List,
    Behavior,
    Transfers,
    Commands,
    Pairs,
    Keys,
}

const PAGES: &[(Page, &str, &str)] = &[
    (Page::Look, "@palette", mark("Appearance")),
    (Page::List, "@list", mark("List")),
    (Page::Behavior, "@settings", mark("Behavior")),
    (Page::Transfers, "@transfers", mark("Transfers")),
    (Page::Commands, "@zap", mark("Commands")),
    (Page::Pairs, "@link", mark("Folder pairs")),
    (Page::Keys, "@keyboard", mark("Shortcuts")),
];

/// The speed limits offered for new transfers.
const LIMITS: &[u64] = &[0, 1 << 20, 5 << 20, 10 << 20, 25 << 20, 50 << 20, 100 << 20, 250 << 20];

const W: f32 = 780.0;
const H: f32 = 560.0;

fn page_id() -> egui::Id {
    egui::Id::unique("settings-page")
}

/// Opens the settings on `page` (F1 and ? open the shortcuts).
pub fn show_page(ctx: &egui::Context, page: Page) {
    ctx.memory_mut(|m| m.data.insert_temp(page_id(), page));
}

/// What a change in the settings asks of the window.
#[derive(Default)]
struct Effects {
    /// language, theme or interface size
    restyle: bool,
    /// the panes sort or filter again
    resort: bool,
}

impl App {
    pub fn draw_settings_window(&mut self, ctx: &egui::Context) {
        if self.keys_open {
            self.keys_open = false;
            self.settings_open = true;
            show_page(ctx, Page::Keys);
        }
        if !self.settings_open {
            return;
        }
        let pal = self.pal;
        let mut page = ctx.memory(|m| m.data.get_temp::<Page>(page_id())).unwrap_or_default();
        let mut fx = Effects::default();
        let mut close = false;
        let mut reset = false;
        let mut assoc = false;
        let frame = egui::Frame::window(&ctx.global_style())
            .fill(pal.surface)
            .corner_radius(CornerRadius::same(12))
            .stroke(Stroke::new(1.0, pal.border))
            .inner_margin(egui::Margin::ZERO);
        egui::Window::new(tr("Settings"))
            .id(egui::Id::unique("settings-window"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .fixed_size([W, H])
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(frame)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                // head: the icon, the title, the close button
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                    ui.painter().rect_filled(r, CornerRadius::same(10), pal.accent.gamma_multiply(0.18));
                    crate::widgets::glyph(ui.painter(), r.center(), 19.0, "@settings", pal.accent);
                    ui.add_space(4.0);
                    ui.label(RichText::new(tr("Settings")).font(FontId::new(16.0, FontFamily::Name("bold".into()))).color(pal.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(14.0);
                        if crate::ui::tool_button(ui, crate::ui::G_CLOSE, tr("Close"), true, false, &pal).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(8.0);
                let body_h = H - 14.0 - 36.0 - 8.0 - 62.0;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    // the side navigation
                    let (nav_rect, _) = ui.allocate_exact_size(Vec2::new(170.0, body_h), Sense::hover());
                    let mut nav = ui.new_child(egui::UiBuilder::new().max_rect(nav_rect.shrink(8.0)).layout(egui::Layout::top_down(egui::Align::Min)));
                    nav.spacing_mut().item_spacing.y = 2.0;
                    for (p, glyph, label) in PAGES {
                        if widgets::nav(&mut nav, &pal, glyph, tr(label), page == *p) {
                            page = *p;
                        }
                    }
                    // SynoFile's credits at the foot of the navigation: the version, the
                    // author with the GitHub mark
                    {
                        let c = pal.muted.gamma_multiply(0.75);
                        let x = nav_rect.center().x;
                        let font = egui::FontId::proportional(11.0);
                        ui.painter().text(
                            egui::pos2(x, nav_rect.bottom() - 30.0),
                            egui::Align2::CENTER_CENTER,
                            format!("v{}", env!("CARGO_PKG_VERSION")),
                            font.clone(),
                            c,
                        );
                        let name = ui.painter().layout_no_wrap("Marco Ziliani".into(), font, c);
                        let w = name.size().x + 6.0 + 13.0;
                        let y = nav_rect.bottom() - 13.0;
                        let left = x - w / 2.0;
                        ui.painter().galley(egui::pos2(left, y - name.size().y / 2.0), name.clone(), c);
                        let gh = egui::Rect::from_center_size(egui::pos2(left + name.size().x + 6.0 + 6.5, y), Vec2::splat(15.0));
                        let r = ui.interact(gh, ui.scope_id().with("credits-github"), Sense::click()).on_hover_text("GitHub");
                        let gc = if r.hovered() { pal.text } else { c };
                        if r.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        ui.painter().text(gh.center(), egui::Align2::CENTER_CENTER, "\u{f09b}", crate::widgets::icons(13.0), gc);
                        if r.clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/rylos"));
                        }
                    }
                    ui.painter().vline(nav_rect.right(), nav_rect.y_range(), Stroke::new(1.0, pal.border));
                    // the page
                    let (sec_rect, _) = ui.allocate_exact_size(Vec2::new(W - 170.0, body_h), Sense::hover());
                    let mut sec =
                        ui.new_child(egui::UiBuilder::new().max_rect(sec_rect.shrink2(Vec2::new(18.0, 4.0))).layout(egui::Layout::top_down(egui::Align::Min)));
                    egui::ScrollArea::vertical().id_salt(("settings-page", page)).auto_shrink([false, false]).show(&mut sec, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                        // room for the scroll bar on the right
                        ui.set_max_width(ui.available_width() - 16.0);
                        match page {
                            Page::Look => self.look_page(ui, &pal, &mut fx),
                            Page::List => self.list_page(ui, &pal, &mut fx),
                            Page::Behavior => assoc = self.behavior_page(ui, &pal),
                            Page::Transfers => self.transfers_page(ui, &pal),
                            Page::Commands => self.commands_page(ui, &pal),
                            Page::Pairs => self.pairs_page(ui, &pal),
                            Page::Keys => keys_page(ui, &pal, &self.cfg),
                        }
                        ui.add_space(8.0);
                    });
                });
                // foot
                let foot = ui.available_rect_before_wrap();
                ui.painter().hline(foot.x_range(), foot.top(), Stroke::new(1.0, pal.border));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    if ui.add(egui::Button::new(RichText::new(tr("Reset to defaults")).color(pal.muted)).frame(false).min_size(Vec2::new(0.0, 32.0))).clicked()
                    {
                        reset = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(18.0);
                        let done = egui::Button::new(RichText::new(tr("Done")).color(if pal.dark { pal.bg } else { Color32::WHITE }).strong())
                            .fill(pal.accent)
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(88.0, 32.0));
                        if ui.add(done).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(14.0);
            });
        show_page(ctx, page);
        if reset {
            let keep = std::mem::take(&mut self.cfg);
            self.cfg = Config {
                language: keep.language,
                favorites: keep.favorites,
                favorite_labels: keep.favorite_labels,
                favorites_order: keep.favorites_order,
                session: keep.session,
                session_current: keep.session_current,
                folder_pairs: keep.folder_pairs,
                sidebar_width: keep.sidebar_width,
                commands: keep.commands,
                keys: keep.keys,
                // what the user has made, not chosen
                folder_icons: keep.folder_icons,
                rename_presets: keep.rename_presets,
                saved_searches: keep.saved_searches,
                layouts: keep.layouts,
                layout_before: keep.layout_before,
                section_labels: keep.section_labels,
                descriptions: keep.descriptions,
                ..Config::default()
            };
            self.limit = self.cfg.speed_limit;
            fx.restyle = true;
            fx.resort = true;
        }
        if fx.restyle {
            self.apply_style();
        }
        if fx.resort {
            let cfg = self.cfg.clone();
            for t in &mut self.tabs {
                for p in &mut t.panes {
                    p.refresh(&cfg);
                }
            }
        }
        if assoc {
            self.assoc = Some(crate::assoc_ui::Assoc::new(ctx));
            close = true;
        }
        if close {
            ctx.memory_mut(|m| m.data.remove::<usize>(capture_id()));
            self.settings_open = false;
            self.cfg.save();
        }
    }

    fn look_page(&mut self, ui: &mut egui::Ui, pal: &Palette, fx: &mut Effects) {
        let c = &mut self.cfg;
        widgets::row(ui, pal, tr("Language"), "", false, |ui| {
            // each language by its own name, never translated
            let mut cur = crate::i18n::Lang::from_code(&c.language);
            let opts: Vec<(crate::i18n::Lang, &str)> = crate::i18n::LANGS.iter().map(|l| (*l, l.name())).collect();
            if widgets::seg(ui, pal, &mut cur, &opts) {
                c.language = cur.code().into();
                fx.restyle = true;
            }
        });
        widgets::row(ui, pal, tr("Theme"), "", false, |ui| {
            fx.restyle |= widgets::seg(ui, pal, &mut c.theme, &[(ThemeChoice::Dark, tr("Dark")), (ThemeChoice::Light, tr("Light"))]);
        });
        widgets::row(ui, pal, tr("Interface size"), "Ctrl+= / Ctrl+- / Ctrl+0", false, |ui| {
            let r = ui.add(egui::Slider::new(&mut c.ui_scale, 0.6..=2.0).step_by(0.05).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
            // applied once let go: the window would rescale under the pointer
            fx.restyle |= r.drag_stopped() || (r.changed() && !r.dragged());
        });
        widgets::row(ui, pal, tr("Text size"), tr("In the list and the columns"), false, |ui| {
            widgets::seg(ui, pal, &mut c.text_size, &[(TextSize::Small, tr("Small")), (TextSize::Normal, tr("Normal")), (TextSize::Large, tr("Large"))]);
        });
        widgets::row(ui, pal, tr("Row density"), "", false, |ui| {
            widgets::seg(ui, pal, &mut c.density, &[(Density::Compact, tr("Compact")), (Density::Normal, tr("Normal"))]);
        });
        widgets::row(ui, pal, tr("File icons"), tr("eza's icons (Nerd Font), by type and by name"), false, |ui| {
            widgets::switch(ui, &mut c.icons, pal);
        });
        widgets::row(ui, pal, tr("Name colors"), tr("eza's colors: blue folders, purple images, red archives…"), false, |ui| {
            widgets::switch(ui, &mut c.colors, pal);
        });
        widgets::row(ui, pal, tr("System folders in gray"), tr("lost+found, .Trash-1000, $RECYCLE.BIN, #recycle…"), false, |ui| {
            widgets::switch(ui, &mut c.grey_system, pal);
        });
        widgets::row(ui, pal, tr("Thumbnails"), tr("In the grid: the freedesktop cache shared with the other applications"), false, |ui| {
            widgets::switch(ui, &mut c.thumbnails, pal);
        });
        widgets::row(ui, pal, tr("Grid tile size"), "", true, |ui| {
            ui.add(egui::Slider::new(&mut c.grid_size, 48.0..=256.0).step_by(4.0).custom_formatter(|v, _| format!("{v:.0} px")));
        });
    }

    fn list_page(&mut self, ui: &mut egui::Ui, pal: &Palette, fx: &mut Effects) {
        let c = &mut self.cfg;
        let mut sw = |ui: &mut egui::Ui, label: &str, hint: &str, v: &mut bool, resort: bool| {
            widgets::row(ui, pal, label, hint, false, |ui| {
                if widgets::switch(ui, v, pal).changed() && resort {
                    fx.resort = true;
                }
            });
        };
        sw(ui, tr("Folders first"), tr("Like eza --group-directories-first"), &mut c.folders_first, true);
        sw(ui, tr("Expandable folders"), tr("In the list view an arrow opens the folder in place (→ opens, ← closes)"), &mut c.expand_folders, true);
        sw(ui, tr("Show hidden files"), tr("Those starting with a dot (Ctrl+H)"), &mut c.show_hidden, true);
        sw(ui, tr("Hidden files last"), tr("When shown, after the others"), &mut c.hidden_last, true);
        sw(ui, tr("Show favorites"), tr("The Favorites section of the sidebar; they stay saved while hidden"), &mut c.show_favorites, false);
        sw(ui, tr("Remember view and sort for each folder"), tr("Otherwise the last ones used apply to all"), &mut c.per_folder, false);
        sw(ui, tr("Highlight today's dates"), tr("In the Modified column"), &mut c.today_highlight, false);
        sw(ui, tr("Binary sizes"), tr("KiB, MiB, GiB (1024) instead of kB, MB, GB (1000)"), &mut c.binary_sizes, false);
        sw(ui, tr("Relative dates"), tr("“3 h ago” instead of “29 Oct 21:45”"), &mut c.relative_dates, false);
        sw(
            ui,
            tr("Always full dates"),
            tr("Day, month, year and time for every file, instead of the time for the last six months and the year for older ones"),
            &mut c.full_dates,
            false,
        );
        sw(ui, tr("Permissions column"), "", &mut c.col_perms, false);
        sw(ui, tr("Owner column"), "", &mut c.col_owner, false);
        sw(ui, tr("Size column"), "", &mut c.col_size, false);
        sw(ui, tr("Kind column"), "", &mut c.col_kind, false);
        sw(ui, tr("Created column"), tr("When the file was made, where the filesystem keeps it"), &mut c.col_created, false);
        sw(ui, tr("Accessed column"), "", &mut c.col_accessed, false);
        sw(ui, tr("Dimensions column"), tr("Width × height of pictures and videos"), &mut c.col_dims, false);
        sw(ui, tr("Duration column"), tr("The length of songs and videos"), &mut c.col_duration, false);
        sw(ui, tr("Git column"), tr("In a git work tree: M modified, A added, ? untracked, I ignored"), &mut c.col_git, false);
        widgets::row(ui, pal, tr("Modified column"), "", true, |ui| {
            widgets::switch(ui, &mut c.col_modified, pal);
        });
    }

    /// True when the window of the default applications is asked for.
    fn behavior_page(&mut self, ui: &mut egui::Ui, pal: &Palette) -> bool {
        let here = self.pane().dir().map(std::path::Path::to_path_buf);
        let c = &mut self.cfg;
        widgets::row(ui, pal, tr("Open with one click"), tr("Otherwise with a double click"), false, |ui| {
            widgets::switch(ui, &mut c.single_click, pal);
        });
        widgets::row(ui, pal, tr("Vim keys"), tr("j/k to move, h to go up, l to open, gg and G"), false, |ui| {
            widgets::switch(ui, &mut c.vim_keys, pal);
        });
        widgets::row(ui, pal, tr("Confirm before deleting"), tr("Before deleting permanently, without the trash"), false, |ui| {
            widgets::switch(ui, &mut c.confirm_delete, pal);
        });
        widgets::row(ui, pal, tr("On start open"), "", false, |ui| {
            let opts = [(StartIn::Last, tr("The last tabs")), (StartIn::Home, tr("The home folder")), (StartIn::Folder, tr("The chosen folder"))];
            select(ui, "start-in", &mut c.start_in, &opts);
        });
        widgets::row(ui, pal, tr("New tabs open in"), tr("Ctrl+T and the + of the tab bar"), false, |ui| {
            let opts = [(NewTabIn::Current, tr("Current folder")), (NewTabIn::Home, tr("The home folder")), (NewTabIn::Folder, tr("The chosen folder"))];
            select(ui, "new-tab-in", &mut c.new_tab_in, &opts);
        });
        widgets::row(ui, pal, tr("Chosen folder"), tr("For the start and the new tabs"), false, |ui| {
            if let Some(d) = &here
                && ui.button(tr("Use this folder")).on_hover_text(crate::vfs::display(d)).clicked()
            {
                c.start_folder = d.clone();
            }
            let mut text = if c.start_folder.as_os_str().is_empty() { String::new() } else { crate::fsx::tilde(&c.start_folder) };
            let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(220.0).hint_text(tr("Home")));
            if r.changed() {
                c.start_folder = if text.trim().is_empty() { std::path::PathBuf::new() } else { crate::fsx::expand_tilde(text.trim()) };
            }
        });
        widgets::row(ui, pal, tr("Terminal"), tr("The command of \"Open terminal here\" (F4)"), false, |ui| {
            ui.add(egui::TextEdit::singleline(&mut c.terminal).desired_width(220.0).hint_text(tr("$TERMINAL or the first one found")));
        });
        // the sections of the sidebar shown (their menus hide them too)
        for (key, label, hint) in [
            ("places", tr("Places in the sidebar"), tr("Home, the user folders, the trash and the root")),
            ("devices", tr("Devices in the sidebar"), tr("Drives not mounted, network mounts, phones and cameras")),
            ("connections", tr("Connections in the sidebar"), tr("The SMB and SFTP servers")),
        ] {
            widgets::row(ui, pal, label, hint, false, |ui| {
                let mut on = !c.hidden_sections.iter().any(|k| k == key);
                if widgets::switch(ui, &mut on, pal).changed() {
                    c.hidden_sections.retain(|k| k != key);
                    if !on {
                        c.hidden_sections.push(key.to_string());
                    }
                }
            });
        }
        let drives = c.hidden_sections.iter().filter(|k| k.starts_with("drive:")).count();
        if drives > 0 || !c.hidden_places.is_empty() {
            widgets::row(ui, pal, tr("Hidden in the sidebar"), &trf("{} drives, {} places", &[&drives, &c.hidden_places.len()]), false, |ui| {
                if ui.button(tr("Show them")).clicked() {
                    c.hidden_sections.retain(|k| !k.starts_with("drive:"));
                    c.hidden_places.clear();
                }
            });
        }
        widgets::row(ui, pal, tr("Stay in memory"), tr("After the window closes: the next window opens at once"), false, |ui| {
            widgets::switch(ui, &mut c.stay_in_memory, pal);
        });
        let mut assoc = false;
        widgets::row(ui, pal, tr("Default applications and file types…"), tr("The applications that open each kind of file, for every program"), true, |ui| {
            assoc = ui.button(tr("Open")).clicked();
        });
        assoc
    }

    /// The folder pairs (link.rs): one per row with its remove button, then two fields to
    /// add one, filled in with the panes' folders.
    fn pairs_page(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui.add_space(10.0);
        ui.label(
            RichText::new(tr(
                "In two panes, a folder under one side of a pair opens the same place under the other side in the other pane: with the navigation lock (Ctrl+Shift+L) by itself, otherwise with “Open the paired folder”.",
            ))
            .color(pal.muted),
        );
        ui.add_space(6.0);
        let mut remove = None;
        for (i, pair) in self.cfg.folder_pairs.iter().enumerate() {
            let label = format!("{}  ↔  {}", pair.left, pair.right);
            widgets::row(ui, pal, &label, "", false, |ui| {
                if widgets::btn(ui, pal, Some("@trash"), tr("Remove"), widgets::Btn::Danger, true, true).clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.cfg.folder_pairs.remove(i);
        }
        // the new pair's two sides, kept between frames; first the two panes' folders
        let id = ui.scope_id().with("new-pair");
        let (mut left, mut right) = ui.data(|d| d.get_temp::<(String, String)>(id)).unwrap_or_else(|| {
            let t = self.tab();
            let text = |i: usize| t.panes.get(i).and_then(|p| p.dir()).map(crate::link::pair_text).unwrap_or_default();
            (text(0), text(1))
        });
        let mut add = false;
        widgets::row(ui, pal, tr("Left folder"), tr("A path, ~/… or a server's address"), false, |ui| {
            ui.add(egui::TextEdit::singleline(&mut left).desired_width(320.0));
        });
        widgets::row(ui, pal, tr("Right folder"), tr("The folder linked with it"), true, |ui| {
            let ok = !left.trim().is_empty() && !right.trim().is_empty() && left.trim() != right.trim();
            add = widgets::btn(ui, pal, Some("@plus"), tr("Add"), widgets::Btn::Primary, ok, true).clicked() && ok;
            ui.add_space(6.0);
            ui.add(egui::TextEdit::singleline(&mut right).desired_width(320.0 - 70.0));
        });
        if add {
            let pair = crate::config::FolderPair { left: left.trim().to_string(), right: right.trim().to_string() };
            if !self.cfg.folder_pairs.contains(&pair) {
                self.cfg.folder_pairs.push(pair);
            }
            ui.data_mut(|d| d.remove::<(String, String)>(id));
        } else {
            ui.data_mut(|d| d.insert_temp(id, (left, right)));
        }
    }

    fn transfers_page(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let c = &mut self.cfg;
        widgets::row(ui, pal, tr("When an item already exists"), tr("The starting choice for copies and moves"), false, |ui| {
            let opts: Vec<(Conflict, &str)> =
                [Conflict::Ask, Conflict::Rename, Conflict::Skip, Conflict::Overwrite, Conflict::Newer].iter().map(|k| (*k, k.label())).collect();
            select(ui, "conflict", &mut c.conflict, &opts);
        });
        let mut limit = c.speed_limit;
        widgets::row(ui, pal, tr("Speed limit"), tr("Can be changed during the transfer"), false, |ui| {
            let names: Vec<String> = LIMITS.iter().map(|&v| if v == 0 { tr("No limit").to_string() } else { format!("{} MiB/s", v >> 20) }).collect();
            let opts: Vec<(u64, &str)> = LIMITS.iter().zip(&names).map(|(v, n)| (*v, n.as_str())).collect();
            select(ui, "limit", &mut limit, &opts);
        });
        if limit != c.speed_limit {
            c.speed_limit = limit;
            self.limit = limit;
        }
        let c = &mut self.cfg;
        widgets::row(ui, pal, tr("Show the transfer window for long copies"), tr("Otherwise the transfer goes on in the background"), false, |ui| {
            widgets::switch(ui, &mut c.open_transfer_window, pal);
        });
        widgets::row(ui, pal, tr("Close the transfer window when done"), tr("If the copy ends without errors; each window has its own box too"), false, |ui| {
            widgets::switch(ui, &mut c.close_transfer_window, pal);
        });
        widgets::row(ui, pal, tr("Desktop notification at the end"), tr("Of a long transfer, when the window is not in front"), true, |ui| {
            widgets::switch(ui, &mut c.notify, pal);
        });
    }
}

impl App {
    /// The user's commands: a row each (its name, its line, its key), the one opened below
    /// its row with all its fields; they are added, moved and removed here.
    fn commands_page(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        widgets::hint(
            ui,
            pal,
            tr(
                "Run by sh in the folder, on the selected items: %f their paths, %F the first, %n their names, %d the folder, %D the other pane's folder, %% a %. Only in folders of this computer.",
            ),
        );
        ui.add_space(6.0);
        let open_id = egui::Id::unique("settings-command-open");
        let mut open = ui.ctx().data(|d| d.get_temp::<usize>(open_id));
        let n = self.cfg.commands.len();
        let mut swap = None;
        let mut remove = None;
        for i in 0..n {
            ui.push_id(("command", i), |ui| {
                let c = &self.cfg.commands[i];
                let name = if c.name.trim().is_empty() { tr("Untitled").to_string() } else { c.name.clone() };
                let key = usercmd::parse_key(&c.key).map(usercmd::key_text).unwrap_or_default();
                let line = c.command.clone();
                widgets::row(ui, pal, &name, &line, false, |ui| {
                    if widgets::btn(ui, pal, Some("@trash"), "", Btn::Ghost, true, true).on_hover_text(tr("Remove")).clicked() {
                        remove = Some(i);
                    }
                    if widgets::btn(ui, pal, Some("@down"), "", Btn::Ghost, i + 1 < n, true).on_hover_text(tr("Move down")).clicked() {
                        swap = Some(i);
                    }
                    if widgets::btn(ui, pal, Some("@up"), "", Btn::Ghost, i > 0, true).on_hover_text(tr("Move up")).clicked() {
                        swap = Some(i - 1);
                    }
                    let label = if open == Some(i) { tr("Close") } else { tr("Edit") };
                    if widgets::btn(ui, pal, None, label, Btn::Normal, true, true).clicked() {
                        open = if open == Some(i) { None } else { Some(i) };
                    }
                    if !key.is_empty() {
                        ui.add_space(6.0);
                        // right to left: the caps come in reverse
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            key_caps(ui, pal, &key);
                        });
                    }
                });
                if open == Some(i) {
                    self.command_fields(ui, pal, i);
                }
            });
        }
        ui.add_space(10.0);
        if widgets::btn(ui, pal, Some("@plus"), tr("Add a command"), Btn::Primary, true, false).clicked() {
            self.cfg.commands.push(usercmd::UserCommand { name: tr("New command").into(), ..Default::default() });
            open = Some(n);
        }
        if let Some(i) = swap {
            self.cfg.commands.swap(i, i + 1);
            open = open.map(|o| {
                if o == i {
                    i + 1
                } else if o == i + 1 {
                    i
                } else {
                    o
                }
            });
        }
        if let Some(i) = remove {
            self.cfg.commands.remove(i);
            open = open.filter(|&o| o != i).map(|o| if o > i { o - 1 } else { o });
        }
        if swap.is_some() || remove.is_some() {
            ui.ctx().memory_mut(|m| m.data.remove::<usize>(capture_id()));
        }
        ui.ctx().data_mut(|d| {
            if let Some(o) = open {
                d.insert_temp(open_id, o);
            } else {
                d.remove::<usize>(open_id);
            }
        });
    }

    /// The fields of command `i`.
    fn command_fields(&mut self, ui: &mut egui::Ui, pal: &Palette, i: usize) {
        let conflict = usercmd::parse_key(&self.cfg.commands[i].key).and_then(|k| usercmd::conflict(&self.cfg, k, i));
        let c = &mut self.cfg.commands[i];
        egui::Frame::NONE.fill(pal.surface2).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::symmetric(14, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::field(ui, pal, tr("Name"), |ui| widgets::input(ui, pal, egui::TextEdit::singleline(&mut c.name), 0.0));
            widgets::field(ui, pal, tr("Command line"), |ui| {
                widgets::input(ui, pal, egui::TextEdit::singleline(&mut c.command).hint_text(widgets::placeholder(pal, "meld %f")), 0.0)
            });
            ui.add_space(10.0);
            widgets::row(ui, pal, tr("Icon"), "", false, |ui| {
                let names: Vec<&str> = crate::lineicons_data::ICONS.iter().map(|(n, _)| *n).collect();
                let mut cur = c.glyph().trim_start_matches('@').to_string();
                let opts: Vec<(String, &str)> = names.iter().map(|n| (n.to_string(), *n)).collect();
                if widgets::select(ui, pal, ("command-icon", i), &mut cur, &opts, 160.0) {
                    c.icon = cur.clone();
                }
                let (r, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                widgets::glyph(ui.painter(), r.center(), 18.0, &c.glyph(), pal.text);
            });
            widgets::row(ui, pal, tr("Key"), conflict.as_deref().unwrap_or(""), false, |ui| {
                key_field(ui, pal, i, &mut c.key);
            });
            widgets::row(ui, pal, tr("In the menu of files and folders"), "", false, |ui| {
                widgets::switch(ui, &mut c.on_files, pal);
            });
            widgets::row(ui, pal, tr("In the menu of the folder"), tr("A right click on the empty space"), false, |ui| {
                widgets::switch(ui, &mut c.on_folder, pal);
            });
            widgets::row(ui, pal, tr("Run in a terminal"), tr("It stays open at the end, until Enter"), false, |ui| {
                widgets::switch(ui, &mut c.terminal, pal);
            });
            widgets::row(ui, pal, tr("Reload the folders when it ends"), "", true, |ui| {
                widgets::switch(ui, &mut c.refresh, pal);
            });
        });
        ui.add_space(6.0);
    }
}

fn capture_id() -> egui::Id {
    egui::Id::unique("settings-key-capture")
}

/// Whether a key field waits for a key (app.rs leaves Escape to it).
pub fn capturing(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<usize>(capture_id())).is_some()
}

/// The key of command `i`: a button that, pressed, takes the next key (Escape gives up),
/// and one that clears it.
fn key_field(ui: &mut egui::Ui, pal: &Palette, i: usize, key: &mut String) {
    let waiting = ui.ctx().data(|d| d.get_temp::<usize>(capture_id())) == Some(i);
    if !key.is_empty() && widgets::btn(ui, pal, Some("@close"), "", Btn::Ghost, true, true).on_hover_text(tr("No key")).clicked() {
        key.clear();
    }
    let shown = if waiting {
        tr("Press a key…").to_string()
    } else {
        usercmd::parse_key(key).map(usercmd::key_text).unwrap_or_else(|| if key.is_empty() { tr("None").to_string() } else { key.clone() })
    };
    let kind = if waiting { Btn::Primary } else { Btn::Normal };
    if widgets::btn(ui, pal, Some("@keyboard"), &shown, kind, true, true).clicked() {
        ui.ctx().data_mut(|d| {
            if waiting {
                d.remove::<usize>(capture_id());
            } else {
                d.insert_temp(capture_id(), i);
            }
        });
        return;
    }
    if !waiting {
        return;
    }
    // the first key pressed (a bare Shift or Ctrl is no key); the clipboard keys come as
    // clipboard events
    let ctrl = egui::Modifiers::COMMAND;
    let got = ui.input_mut(|inp| {
        let mut got = None;
        inp.events.retain(|e| {
            if got.is_some() {
                return true;
            }
            got = match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some(egui::KeyboardShortcut::new(*modifiers, *key)),
                egui::Event::Copy => Some(egui::KeyboardShortcut::new(ctrl, egui::Key::C)),
                egui::Event::Cut => Some(egui::KeyboardShortcut::new(ctrl, egui::Key::X)),
                egui::Event::Paste(_) => Some(egui::KeyboardShortcut::new(ctrl, egui::Key::V)),
                _ => return true,
            };
            false
        });
        got
    });
    if let Some(k) = got {
        if !(k.logical_key == egui::Key::Escape && k.modifiers.is_none()) {
            *key = usercmd::key_text(k);
        }
        ui.ctx().data_mut(|d| d.remove::<usize>(capture_id()));
    }
}

/// A drop-down of choices (rynas's `<select>`).
fn select<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, options: &[(T, &str)]) {
    let cur = options.iter().find(|(v, _)| v == value).map(|(_, l)| *l).unwrap_or("");
    egui::ComboBox::from_id_salt(("settings-select", id)).selected_text(cur).width(200.0).show_ui(ui, |ui| {
        for (v, l) in options {
            if ui.selectable_label(*v == *value, *l).clicked() {
                *value = *v;
            }
        }
    });
}

/// The shortcuts: each key as a key cap, its description beside it.
fn keys_page(ui: &mut egui::Ui, pal: &Palette, cfg: &Config) {
    // the keys config.toml changes, and the commands' keys, first
    let mut own: Vec<(String, String)> = usercmd::changed(&cfg.keys).into_iter().map(|(k, what)| (k, tr(what).to_string())).collect();
    own.extend(cfg.commands.iter().filter_map(|c| usercmd::parse_key(&c.key).map(|k| (usercmd::key_text(k), c.name.clone()))));
    let own: Vec<(&str, &str)> = own.iter().map(|(k, w)| (k.as_str(), w.as_str())).collect();
    let mut groups: Vec<(&str, &[(&str, &str)])> = Vec::new();
    if !own.is_empty() {
        groups.push((mark("Your keys"), &own));
    }
    groups.extend(crate::ui::KEYS.iter().copied());
    for (g, (group, keys)) in groups.iter().enumerate() {
        widgets::title(ui, pal, tr(group));
        // the commands' names stay as written
        let own_group = g == 0 && !own.is_empty();
        let n = keys.len();
        const KEY_W: f32 = 220.0;
        for (i, (k, what)) in keys.iter().enumerate() {
            let w = ui.available_width();
            let left = ui.cursor().left();
            let top = ui.cursor().top();
            let what = if own_group { *what } else { tr(what) };
            let desc = ui.painter().layout(what.to_string(), FontId::proportional(12.5), pal.text, (w - KEY_W).max(80.0));
            let h = desc.size().y.max(20.0);
            let (row, _) = ui.allocate_exact_size(Vec2::new(w, h + 10.0), Sense::hover());
            let caps = egui::Rect::from_min_size(egui::pos2(left, top + 5.0), Vec2::new(KEY_W - 8.0, 20.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(caps).layout(egui::Layout::left_to_right(egui::Align::Center)));
            child.spacing_mut().item_spacing.x = 3.0;
            key_caps(&mut child, pal, k);
            ui.painter().galley(egui::pos2(left + KEY_W, top + 5.0 + (h - desc.size().y) / 2.0 + if desc.size().y < 20.0 { 1.0 } else { 0.0 }), desc, pal.text);
            if i + 1 < n {
                ui.painter().hline(row.x_range(), row.bottom(), Stroke::new(1.0, pal.border));
            }
        }
        ui.add_space(10.0);
    }
}

/// "Ctrl+Shift+T / Alt+1…9" as key caps: `/` and `,` between alternatives, `+` between keys.
fn key_caps(ui: &mut egui::Ui, pal: &Palette, keys: &str) {
    let sep = |ui: &mut egui::Ui, s: &str| {
        ui.label(RichText::new(s).size(11.5).color(pal.subtle));
    };
    for (a, alt) in keys.split(" / ").enumerate() {
        if a > 0 {
            sep(ui, "/");
        }
        for (b, part) in alt.split(", ").enumerate() {
            if b > 0 {
                sep(ui, ",");
            }
            // "Ctrl++" or "+": a plus that is a key
            let mut caps: Vec<&str> = Vec::new();
            let mut rest = part.trim();
            while let Some(i) = rest.char_indices().skip(1).find(|&(_, c)| c == '+').map(|(i, _)| i) {
                caps.push(&rest[..i]);
                rest = &rest[i + 1..];
            }
            caps.push(rest);
            for (c, cap) in caps.iter().enumerate() {
                if c > 0 {
                    sep(ui, "+");
                }
                kbd(ui, pal, tr(cap));
            }
        }
    }
}

/// One key cap, rynas's `kbd`: a mono label in a box with a thicker bottom border.
fn kbd(ui: &mut egui::Ui, pal: &Palette, text: &str) {
    let font = FontId::monospace(11.0);
    let g = ui.painter().layout_no_wrap(text.to_string(), font, pal.text);
    let size = Vec2::new(g.size().x + 10.0, 18.0);
    let (r, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(r, CornerRadius::same(4), pal.surface2, Stroke::new(1.0, pal.border), StrokeKind::Inside);
    ui.painter().hline(r.x_range().shrink(2.0), r.bottom() - 0.5, Stroke::new(1.5, pal.border));
    ui.painter().galley(r.center() - g.size() / 2.0, g, pal.text);
}
