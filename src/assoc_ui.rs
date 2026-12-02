//! The window "Default applications and file types": KDE's two settings pages
//! (kcm_componentchooser and kcm_filetypes) in ryfile, on the files of [`crate::mimeassoc`].

use crate::egui::{self, RichText};
use crate::i18n::{tr, trf};
use crate::mimeassoc::{self as ma, DesktopApp, MimeType};
use crate::theme::Palette;
use crate::widgets;
use std::sync::mpsc::{Receiver, channel};

#[derive(PartialEq, Clone, Copy)]
pub enum Page {
    Defaults,
    Types,
}

/// What is being edited of the chosen type.
struct Edit {
    name: String,
    comment: String,
    patterns: Vec<String>,
    icon: String,
    apps: Vec<String>,
    new_pattern: String,
    own: bool,
    dirty: bool,
}

/// The row of a component, the application chosen, and (type, application) pairs.
type Offer = (usize, String, Vec<(String, String)>);

pub struct Assoc {
    pub open: bool,
    page: Page,
    apps: Vec<DesktopApp>,
    types: Option<Vec<MimeType>>,
    loading: Option<Receiver<(Vec<DesktopApp>, Vec<MimeType>)>>,
    filter: String,
    edit: Option<Edit>,
    /// after a default application changed: the types of that kind another one opens
    offer: Option<Offer>,
    new_type: Option<String>,
    message: Option<(String, bool)>,
}

impl Assoc {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let c = ctx.clone();
        let lang = if crate::i18n::current() == crate::i18n::Lang::It { "it" } else { "" };
        std::thread::spawn(move || {
            let _ = tx.send((ma::apps(), ma::mime_types(lang)));
            c.request_repaint();
        });
        Assoc {
            open: true,
            page: Page::Defaults,
            apps: Vec::new(),
            types: None,
            loading: Some(rx),
            filter: String::new(),
            edit: None,
            offer: None,
            new_type: None,
            message: None,
        }
    }

    fn reload_types(&mut self) {
        let lang = if crate::i18n::current() == crate::i18n::Lang::It { "it" } else { "" };
        self.types = Some(ma::mime_types(lang));
        self.apps = ma::apps();
    }

    fn app_name(&self, id: &str) -> String {
        label_of(&self.apps, id)
    }

    fn select(&mut self, t: &MimeType) {
        self.edit = Some(Edit {
            name: t.name.clone(),
            comment: t.comment.clone(),
            patterns: t.patterns.clone(),
            icon: t.icon.clone(),
            apps: ma::order(&t.name, &self.apps),
            new_pattern: String::new(),
            own: t.own,
            dirty: false,
        });
        self.message = None;
    }

    pub fn draw(&mut self, ctx: &egui::Context, pal: &Palette) {
        if let Some(rx) = &self.loading
            && let Ok((apps, types)) = rx.try_recv()
        {
            self.apps = apps;
            self.types = Some(types);
            self.loading = None;
        }
        let mut open = self.open;
        egui::Window::new(tr("Default applications and file types"))
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .default_size([860.0, 560.0])
            .min_size([640.0, 420.0])
            .frame(widgets::win_frame(pal))
            .show(ctx, |ui| {
                if widgets::window_head(ui, pal, "@external", tr("Default applications and file types"), widgets::Tone::Accent, true) {
                    open = false;
                }
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(200.0);
                        if widgets::nav(ui, pal, "@star", tr("Default applications"), self.page == Page::Defaults) {
                            self.page = Page::Defaults;
                        }
                        if widgets::nav(ui, pal, "@file", tr("File types"), self.page == Page::Types) {
                            self.page = Page::Types;
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        if self.loading.is_some() {
                            ui.add_space(40.0);
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(tr("Reading the applications and the file types…"));
                            });
                            return;
                        }
                        match self.page {
                            Page::Defaults => self.defaults_page(ui, pal),
                            Page::Types => self.types_page(ui, pal),
                        }
                    });
                });
            });
        self.open = open;
    }

    // ---- default applications ----

    fn defaults_page(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        widgets::title(ui, pal, tr("Default applications"));
        ui.label(RichText::new(tr("The applications every program opens for links, folders and files of each kind.")).color(pal.subtle).size(12.5));
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let n = ma::COMPONENTS.len();
            for (i, c) in ma::COMPONENTS.iter().enumerate() {
                let cands: Vec<(String, String)> = ma::candidates(c, &self.apps).into_iter().map(|a| (a.id.clone(), label_of(&self.apps, &a.id))).collect();
                let cur = ma::current(c, &self.apps);
                let cur_name = cur.as_deref().map(|id| self.app_name(id)).unwrap_or_else(|| tr("None").to_string());
                let mut chosen: Option<String> = None;
                widgets::row(ui, pal, tr(c.label), "", i + 1 == n && self.offer.as_ref().is_none_or(|o| o.0 != i), |ui| {
                    egui::ComboBox::from_id_salt(("component", c.key)).selected_text(cur_name).width(260.0).show_ui(ui, |ui| {
                        for (id, name) in &cands {
                            if ui.selectable_label(cur.as_deref() == Some(id), name).clicked() {
                                chosen = Some(id.clone());
                            }
                        }
                    });
                });
                if let Some(id) = chosen {
                    match ma::set_component(c, &id, &self.apps, false) {
                        Ok(()) => {
                            let other = ma::elsewhere(c, &id, &self.apps);
                            self.offer = (!other.is_empty()).then(|| (i, id.clone(), other));
                        }
                        Err(e) => self.message = Some((e, true)),
                    }
                }
                if let Some((oi, id, list)) = self.offer.clone()
                    && oi == i
                {
                    let name = self.app_name(&id);
                    egui::Frame::new().fill(pal.surface2).corner_radius(8).inner_margin(10).show(ui, |ui| {
                        let kinds: Vec<String> = list.iter().take(4).map(|(m, a)| format!("{m} → {a}")).collect();
                        ui.label(trf("{} more types of this kind open with other applications:", &[&list.len()]));
                        ui.label(RichText::new(kinds.join("\n")).font(egui::FontId::monospace(12.0)).color(pal.muted));
                        ui.horizontal(|ui| {
                            if ui.button(trf("Open them all with {}", &[&name])).clicked() {
                                for (m, _) in &list {
                                    let _ = ma::set_default(m, &id, &self.apps);
                                }
                                self.offer = None;
                            }
                            if ui.button(tr("Leave them")).clicked() {
                                self.offer = None;
                            }
                        });
                    });
                }
            }
            if let Some((m, err)) = &self.message {
                ui.label(RichText::new(m).color(if *err { pal.crit } else { pal.ok }));
            }
        });
    }

    // ---- file types ----

    fn types_page(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        ui.horizontal_top(|ui| {
            // the list, by media type, with a filter
            ui.vertical(|ui| {
                ui.set_width(280.0);
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text(tr("Search: type, description or *.ext")).desired_width(270.0));
                ui.add_space(4.0);
                let f = self.filter.trim().to_lowercase();
                let f = f.strip_prefix("*.").map(|e| format!(".{e}")).unwrap_or(f);
                let mut picked: Option<MimeType> = None;
                egui::ScrollArea::vertical().id_salt("types-list").auto_shrink([false, false]).max_height(ui.available_height() - 34.0).show(ui, |ui| {
                    let types = self.types.as_deref().unwrap_or_default();
                    let mut groups: std::collections::BTreeMap<&str, Vec<&MimeType>> = std::collections::BTreeMap::new();
                    for t in types {
                        let hit = f.is_empty()
                            || t.name.contains(&f)
                            || t.comment.to_lowercase().contains(&f)
                            || t.patterns.iter().any(|p| p.to_lowercase().contains(&f));
                        if hit {
                            groups.entry(t.name.split('/').next().unwrap_or("")).or_default().push(t);
                        }
                    }
                    for (media, list) in groups {
                        egui::CollapsingHeader::new(RichText::new(format!("{media}  ({})", list.len())).color(pal.text))
                            .id_salt(("media", media))
                            .open((!f.is_empty()).then_some(true))
                            .show(ui, |ui| {
                                for t in list {
                                    let sub = t.name.split('/').nth(1).unwrap_or("");
                                    let on = self.edit.as_ref().is_some_and(|e| e.name == t.name);
                                    let r = ui.selectable_label(on, sub).on_hover_text(if t.comment.is_empty() {
                                        t.name.clone()
                                    } else {
                                        format!("{}\n{}", t.comment, t.name)
                                    });
                                    if r.clicked() {
                                        picked = Some(t.clone());
                                    }
                                }
                            });
                    }
                });
                if let Some(t) = picked {
                    self.select(&t);
                }
                ui.horizontal(|ui| {
                    if ui.button(tr("New type…")).clicked() {
                        self.new_type = Some(String::new());
                    }
                });
            });
            ui.separator();
            ui.vertical(|ui| self.type_details(ui, pal));
        });
        self.new_type_dialog(ui.ctx(), pal);
    }

    fn type_details(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let apps = self.apps.clone();
        let Some(mut edit) = self.edit.take() else {
            ui.add_space(40.0);
            ui.label(RichText::new(tr("Choose a file type on the left.")).color(pal.subtle));
            return;
        };
        let e = &mut edit;
        let message = self.message.clone();
        let mut act: Option<u8> = None;
        widgets::title(ui, pal, &e.name);
        egui::ScrollArea::vertical().id_salt("type-details").auto_shrink([false, false]).show(ui, |ui| {
            ui.label(RichText::new(tr("Description")).color(pal.subtle).size(12.0));
            if ui.add(egui::TextEdit::singleline(&mut e.comment).desired_width(f32::INFINITY)).changed() {
                e.dirty = true;
            }
            ui.add_space(8.0);
            ui.label(RichText::new(tr("File name patterns")).color(pal.subtle).size(12.0));
            let mut drop = None;
            ui.horizontal_wrapped(|ui| {
                for (i, p) in e.patterns.iter().enumerate() {
                    egui::Frame::new().fill(pal.surface2).corner_radius(6).inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(p).font(egui::FontId::monospace(12.5)));
                            if ui.small_button("×").on_hover_text(tr("Remove")).clicked() {
                                drop = Some(i);
                            }
                        });
                    });
                }
            });
            if let Some(i) = drop {
                e.patterns.remove(i);
                e.dirty = true;
            }
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut e.new_pattern).hint_text("*.ext").desired_width(160.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button(tr("Add")).clicked() || enter) && !e.new_pattern.trim().is_empty() {
                    let p = e.new_pattern.trim().to_string();
                    if !e.patterns.contains(&p) {
                        e.patterns.push(p);
                        e.dirty = true;
                    }
                    e.new_pattern.clear();
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new(tr("Applications, in order of preference")).color(pal.subtle).size(12.0));
            let mut action: Option<(usize, i32)> = None;
            let n = e.apps.len();
            for (i, id) in e.apps.iter().enumerate() {
                let name = label_of(&apps, id);
                ui.horizontal(|ui| {
                    let label = if i == 0 { format!("{name}   ({})", tr("default")) } else { name };
                    ui.label(RichText::new(label).color(if i == 0 { pal.text } else { pal.muted }));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text(tr("Remove")).clicked() {
                            action = Some((i, 0));
                        }
                        if ui.add_enabled(i + 1 < n, egui::Button::new("↓").small()).on_hover_text(tr("Move down")).clicked() {
                            action = Some((i, 1));
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text(tr("Move up")).clicked() {
                            action = Some((i, -1));
                        }
                    });
                });
            }
            if let Some((i, d)) = action {
                match d {
                    0 => {
                        e.apps.remove(i);
                    }
                    -1 => e.apps.swap(i, i - 1),
                    _ => e.apps.swap(i, i + 1),
                }
                e.dirty = true;
            }
            let mut add: Option<String> = None;
            egui::ComboBox::from_id_salt("add-app").selected_text(tr("Add an application…")).width(280.0).height(360.0).show_ui(ui, |ui| {
                // those that declare the type first, then all the others
                let (mut fit, mut rest): (Vec<&DesktopApp>, Vec<&DesktopApp>) =
                    apps.iter().filter(|a| !e.apps.contains(&a.id) && !a.no_display).partition(|a| a.mimes.contains(&e.name));
                fit.sort_by_key(|a| a.name.to_lowercase());
                rest.sort_by_key(|a| a.name.to_lowercase());
                for a in fit.iter().chain(rest.iter()) {
                    if ui.selectable_label(false, label_of(&apps, &a.id)).clicked() {
                        add = Some(a.id.clone());
                    }
                }
            });
            if let Some(id) = add {
                e.apps.push(id);
                e.dirty = true;
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(e.dirty, egui::Button::new(RichText::new(tr("Apply")).color(pal.accent)).stroke(egui::Stroke::new(1.0, pal.accent))).clicked()
                {
                    act = Some(1);
                }
                if ui.add_enabled(e.dirty, egui::Button::new(tr("Revert"))).clicked() {
                    act = Some(2);
                }
                if e.own
                    && ui
                        .button(RichText::new(tr("Delete my definition")).color(pal.crit))
                        .on_hover_text(tr("The system's definition of the type comes back"))
                        .clicked()
                {
                    act = Some(3);
                }
            });
            if let Some((m, err)) = &message {
                ui.label(RichText::new(m).color(if *err { pal.crit } else { pal.ok }));
            }
        });
        let name = edit.name.clone();
        match act {
            Some(1) => {
                let mut err = None;
                if let Err(x) = ma::set_order(&edit.name, &edit.apps, &apps) {
                    err = Some(x.to_string());
                }
                // the definition is written only when something of it changed
                let original = self.types.as_ref().and_then(|ts| ts.iter().find(|t| t.name == edit.name));
                let def_changed = original.is_none_or(|t| t.comment != edit.comment || t.patterns != edit.patterns || t.icon != edit.icon);
                if def_changed
                    && err.is_none()
                    && let Err(x) = ma::write_type(&edit.name, &edit.comment, &edit.patterns, &edit.icon)
                {
                    err = Some(x);
                }
                edit.dirty = false;
                self.edit = Some(edit);
                let msg = match err {
                    Some(x) => (x, true),
                    None => (tr("Saved").to_string(), false),
                };
                if def_changed {
                    self.reload_types();
                    if let Some(t) = self.types.as_ref().and_then(|ts| ts.iter().find(|t| t.name == name).cloned()) {
                        self.select(&t);
                    }
                }
                self.message = Some(msg);
            }
            Some(2) => {
                if let Some(t) = self.types.as_ref().and_then(|ts| ts.iter().find(|t| t.name == name).cloned()) {
                    self.select(&t);
                }
            }
            Some(3) => {
                self.message = Some(match ma::remove_type(&name) {
                    Ok(()) => (tr("Deleted").to_string(), false),
                    Err(x) => (x, true),
                });
                self.reload_types();
            }
            _ => self.edit = Some(edit),
        }
    }

    fn new_type_dialog(&mut self, ctx: &egui::Context, pal: &Palette) {
        let Some(name) = &mut self.new_type else { return };
        let mut close = false;
        let mut create = None;
        let modal = widgets::modal(ctx, egui::Id::unique("new-file-type"), pal, 440.0, |ui| {
            widgets::head(ui, pal, "@file", tr("New file type"), widgets::Tone::Accent);
            widgets::body(ui, |ui| {
                widgets::field(ui, pal, tr("media/subtype, e.g. text/x-mylog"), |ui| {
                    let r = widgets::input(ui, pal, egui::TextEdit::singleline(name), 0.0);
                    r.request_focus();
                });
            });
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let (mut ok, mut cancel) = (false, false);
            widgets::foot(
                ui,
                |_| {},
                |ui| {
                    ok = widgets::button(ui, pal, tr("Create"), widgets::Btn::Primary).clicked();
                    cancel = widgets::button(ui, pal, tr("Cancel"), widgets::Btn::Normal).clicked();
                },
            );
            if ok || enter {
                create = Some(name.trim().to_string());
            }
            if cancel {
                close = true;
            }
        });
        if modal.should_close() {
            close = true;
        }
        if let Some(n) = create {
            match ma::write_type(&n, "", &[], "") {
                Ok(()) => {
                    self.reload_types();
                    if let Some(t) = self.types.as_ref().and_then(|ts| ts.iter().find(|t| t.name == n).cloned()) {
                        self.select(&t);
                    }
                    self.page = Page::Types;
                    close = true;
                }
                Err(e) => self.message = Some((e, true)),
            }
        }
        if close {
            self.new_type = None;
        }
    }
}

/// An application's name, with its desktop file when another one has the same name
/// (Okular's several entries).
fn label_of(apps: &[DesktopApp], id: &str) -> String {
    match apps.iter().find(|a| a.id == id) {
        Some(a) if apps.iter().filter(|x| x.name == a.name).count() > 1 => format!("{}  ·  {}", a.name, id.trim_end_matches(".desktop")),
        Some(a) => a.name.clone(),
        None => id.trim_end_matches(".desktop").to_string(),
    }
}
