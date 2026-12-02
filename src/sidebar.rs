//! The sidebar: places (home, the XDG folders, trash, root), favorites (ryfile's and
//! the GTK bookmarks every file manager shares), drives and network mounts.

use crate::app::App;
use crate::egui::{self, Align2, CornerRadius, FontFamily, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use crate::fsx;
use crate::i18n::{tr, trf};
use crate::pane::{DragPayload, Loc};
use crate::ui::*;
use std::path::PathBuf;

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
}

impl App {
    pub fn draw_sidebar(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let mut clicks: Vec<Click> = Vec::new();
        let current = self.pane().loc.clone();
        let resp = egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(self.cfg.sidebar_width)
            .size_range(150.0..=400.0)
            .frame(egui::Frame::NONE.fill(pal.surface_nav).inner_margin(egui::Margin::symmetric(6, 8)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    section(ui, tr("Places"), &pal);
                    let home = fsx::home();
                    item(ui, G_HOME, tr("Home"), Some(Loc::Dir(home.clone())), &current, &pal, &mut clicks, None, None);
                    for (name, p) in self.user_dirs.clone() {
                        let g = crate::icons::folder_glyph(&name);
                        item(ui, g, &name, Some(Loc::Dir(p)), &current, &pal, &mut clicks, None, None);
                    }
                    let tg = if self.trash_empty { G_TRASH_EMPTY } else { G_TRASH_FULL };
                    item(ui, tg, tr("Trash"), Some(Loc::Trash), &current, &pal, &mut clicks, None, Some(Click::EmptyTrash));
                    item(ui, G_ROOT, tr("Root"), Some(Loc::Dir(PathBuf::from("/"))), &current, &pal, &mut clicks, None, None);

                    let favs: Vec<(PathBuf, String, bool)> = self
                        .cfg
                        .favorites
                        .iter()
                        .map(|p| (p.clone(), p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()), true))
                        .chain(self.bookmarks.iter().filter(|(p, _)| !self.cfg.favorites.contains(p)).map(|(p, l)| (p.clone(), l.clone(), false)))
                        .collect();
                    if self.cfg.show_favorites && !favs.is_empty() {
                        ui.add_space(10.0);
                        section(ui, tr("Favorites"), &pal);
                        for (p, label, ours) in favs {
                            let g = crate::icons::folder_glyph(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                            let exists = self.fav_ok.get(&p).copied().unwrap_or(true);
                            let extra = if ours { Some(Click::RemoveFavorite(p.clone())) } else { None };
                            item(ui, if exists { g } else { G_STAR }, &label, exists.then(|| Loc::Dir(p.clone())), &current, &pal, &mut clicks, None, extra);
                        }
                    }
                    // the remote servers (SMB, SFTP)
                    ui.add_space(10.0);
                    section(ui, tr("Network"), &pal);
                    for c in crate::vfs::connections() {
                        let connected = crate::vfs::is_connected(&c.id);
                        let extra = connected.then(|| Click::Disconnect(c.id.clone()));
                        // a click opens it where it starts (connecting on a thread): no loc here
                        let r = item(ui, G_NET, &c.name, None, &current, &pal, &mut clicks, None, extra);
                        if r.clicked() {
                            clicks.push(Click::OpenConn(c.id.clone(), false));
                        }
                        if r.middle_clicked() {
                            clicks.push(Click::OpenConn(c.id.clone(), true));
                        }
                        let r = r.on_hover_text(c.uri());
                        r.context_menu(|ui| {
                            if ui.button(tr("Edit connection…")).clicked() {
                                clicks.push(Click::EditConn(c.id.clone()));
                                ui.close();
                            }
                            if connected && ui.button(tr("Disconnect")).clicked() {
                                clicks.push(Click::Disconnect(c.id.clone()));
                                ui.close();
                            }
                        });
                    }
                    // phones and cameras on USB (MTP): opened on a click
                    for c in crate::vfs::mtp_devices() {
                        let connected = crate::vfs::is_connected(&c.id);
                        let extra = connected.then(|| Click::Disconnect(c.id.clone()));
                        let r = item(ui, G_PHONE, &c.name, None, &current, &pal, &mut clicks, None, extra);
                        if r.clicked() {
                            clicks.push(Click::OpenConn(c.id.clone(), false));
                        }
                        if r.middle_clicked() {
                            clicks.push(Click::OpenConn(c.id.clone(), true));
                        }
                        r.on_hover_text(if connected { tr("Phone or camera on USB (MTP)") } else { tr("Phone or camera on USB (MTP): click to open; unlock it and allow file transfer") });
                    }
                    let r = item(ui, G_PLUS, tr("Connect to server…"), None, &current, &pal, &mut clicks, None, None);
                    if r.clicked() {
                        clicks.push(Click::NewConn);
                    }
                    let devices = self.devices.clone();
                    if !devices.is_empty() {
                        ui.add_space(10.0);
                        section(ui, tr("Devices"), &pal);
                        for d in devices {
                            let g = if d.network {
                                G_NET
                            } else if d.removable {
                                G_USB
                            } else {
                                G_DRIVE
                            };
                            let usage = d.mount.as_ref().and_then(|m| self.usage.get(m).copied());
                            match (&d.mount, &d.dev) {
                                (Some(m), dev) => {
                                    let eject = if d.removable { dev.clone().map(|x| Click::Unmount(x, true)) } else { None };
                                    item(ui, g, &d.label, Some(Loc::Dir(m.clone())), &current, &pal, &mut clicks, usage, eject);
                                }
                                (None, Some(dev)) => {
                                    let r = item(ui, g, &d.label, None, &current, &pal, &mut clicks, None, None);
                                    if r.clicked() {
                                        clicks.push(Click::Mount(dev.clone()));
                                    }
                                    r.on_hover_text(trf("{} · {} · not mounted: click to mount", &[dev, &d.fstype]));
                                }
                                _ => {}
                            }
                        }
                    }
                });
            });
        self.cfg.sidebar_width = resp.response.rect.width();
        let ctx = self.ctx.clone();
        for c in clicks {
            match c {
                Click::Go(l) => self.navigate(l),
                Click::NewTab(l) => self.add_tab(l, None),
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
}

fn section(ui: &mut egui::Ui, title: &str, pal: &crate::theme::Palette) {
    ui.add_space(2.0);
    ui.label(RichText::new(title.to_uppercase()).size(10.5).color(pal.subtle).strong());
    ui.add_space(3.0);
}

#[allow(clippy::too_many_arguments)]
fn item(
    ui: &mut egui::Ui,
    glyph: &str,
    label: &str,
    loc: Option<Loc>,
    current: &Loc,
    pal: &crate::theme::Palette,
    clicks: &mut Vec<Click>,
    usage: Option<(u64, u64)>,
    extra: Option<Click>,
) -> egui::Response {
    let h = if usage.is_some() { 34.0 } else { 26.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::click());
    let active = loc.as_ref() == Some(current);
    let drop_target = match &loc {
        Some(Loc::Dir(p)) => Some(p.clone()),
        Some(Loc::Trash) => Some(PathBuf::from("trash:")),
        None => None,
    };
    let hovering_drop = drop_target.is_some() && resp.dnd_hover_payload::<DragPayload>().is_some();
    let bg = if hovering_drop {
        pal.accent.gamma_multiply(0.35)
    } else if active {
        pal.sel
    } else if resp.hovered() {
        pal.surface_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    let top = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 26.0));
    // a folder's icon chosen by hand (iconpick.rs)
    let (glyph, tint) = match &loc {
        Some(Loc::Dir(p)) => {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (crate::icons::dir_glyph(p, glyph), crate::icons::dir_color(p, &name, pal).unwrap_or(pal.t_blue))
        }
        Some(_) => (glyph, pal.t_blue),
        None => (glyph, pal.subtle),
    };
    ui.painter().text(top.left_center() + Vec2::new(14.0, 0.0), Align2::CENTER_CENTER, glyph, FontId::new(15.0, FontFamily::Name("icons".into())), tint);
    let painter = ui.painter_at(Rect::from_min_max(rect.min, Pos2::new(rect.right() - 24.0, rect.bottom())));
    painter.text(top.left_center() + Vec2::new(30.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(13.0), if active { pal.text } else { pal.muted });
    if let Some((free, total)) = usage {
        let bar = Rect::from_min_size(Pos2::new(rect.left() + 30.0, rect.bottom() - 8.0), Vec2::new(rect.width() - 40.0, 3.0));
        ui.painter().rect_filled(bar, CornerRadius::same(2), pal.bg_sunken);
        let used = 1.0 - free as f32 / total.max(1) as f32;
        let mut f = bar;
        f.set_width(bar.width() * used);
        ui.painter().rect_filled(f, CornerRadius::same(2), if used > 0.9 { pal.crit } else { pal.accent.gamma_multiply(0.8) });
    }
    let mut extra_clicked = false;
    if let Some(x) = &extra
        && (resp.hovered() || matches!(x, Click::Unmount(..) | Click::Disconnect(_)))
    {
        let (glyph, tip) = match x {
            Click::Unmount(..) => (G_EJECT, tr("Unmount and power off")),
            Click::Disconnect(_) => (G_EJECT, tr("Disconnect")),
            Click::RemoveFavorite(_) => (G_CLOSE, tr("Remove from favorites")),
            Click::EmptyTrash => ("", ""),
            _ => ("", ""),
        };
        if !glyph.is_empty() {
            let xr = Rect::from_center_size(Pos2::new(rect.right() - 12.0, top.center().y), Vec2::splat(20.0));
            let xresp = ui.interact(xr, ui.scope_id().with(("side-x", label)), Sense::click()).on_hover_text(tip);
            if xresp.hovered() {
                ui.painter().rect_filled(xr, CornerRadius::same(4), pal.surface2);
            }
            ui.painter().text(xr.center(), Align2::CENTER_CENTER, glyph, FontId::new(13.0, FontFamily::Name("icons".into())), pal.subtle);
            if xresp.clicked() {
                extra_clicked = true;
            }
        }
    }
    if extra_clicked {
        if let Some(x) = extra {
            clicks.push(x);
        }
    } else if let Some(l) = &loc {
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
                if ui.button(tr("Icon…")).clicked() {
                    clicks.push(Click::Icon(p.clone(), rect));
                    ui.close();
                }
            });
        }
    }
    let _ = Stroke::NONE;
    if let Some(Loc::Dir(p)) = &loc {
        return resp.on_hover_text(p.display().to_string());
    }
    resp
}
