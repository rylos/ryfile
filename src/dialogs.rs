//! The modal dialogs: new folder or file, delete, empty trash, compress, select by
//! pattern, batch rename, open with, drop menu, copy to.

use crate::app::{App, Dialog, plural};
use crate::egui::{self, RichText, Vec2};
use crate::jobs::{Op, Spec};
use crate::rename::Case;
use std::path::PathBuf;

enum Done {
    Keep,
    Close,
}

fn name_field(ui: &mut egui::Ui, text: &mut String, fresh: &mut bool, select_stem: bool) -> egui::Response {
    let id = ui.scope_id().with("dlg-name");
    let r = ui.add_sized([360.0, 26.0], egui::TextEdit::singleline(text).id(id));
    if *fresh {
        *fresh = false;
        r.request_focus();
        let end = if select_stem { crate::fsx::split_ext(text).0.chars().count() } else { text.chars().count() };
        if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
            st.store(ui.ctx(), id);
        }
    }
    r
}

fn enter(ui: &egui::Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Enter))
}

impl App {
    pub fn draw_dialogs(&mut self, ctx: &egui::Context) {
        if matches!(self.dialog, Dialog::None) {
            return;
        }
        let pal = self.pal;
        let mut dialog = std::mem::replace(&mut self.dialog, Dialog::None);
        let mut done = Done::Keep;
        let modal = egui::Modal::new(egui::Id::unique("dialog")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            match &mut dialog {
                Dialog::None => {}
                Dialog::NewFolder { dir, name, file, fresh } => {
                    ui.heading(if *file { "New file" } else { "New folder" });
                    let r = name_field(ui, name, fresh, *file);
                    let ok = r.lost_focus() && enter(ui);
                    ui.horizontal(|ui| {
                        if ui.button("Create").clicked() || ok {
                            let (d, n, f) = (dir.clone(), name.clone(), *file);
                            self.create(d, n, f);
                            done = Done::Close;
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::ConfirmDelete { paths } => {
                    ui.heading("Delete permanently?");
                    let what = if paths.len() == 1 {
                        format!("“{}”", paths[0].file_name().unwrap_or_default().to_string_lossy())
                    } else {
                        plural(paths.len(), "item", "items")
                    };
                    ui.label(format!("{what} will be deleted for good: they do not go to the trash."));
                    ui.horizontal(|ui| {
                        let del = ui.add(egui::Button::new(RichText::new("Delete").color(pal.crit)).stroke(egui::Stroke::new(1.0, pal.crit)));
                        if del.clicked() || enter(ui) {
                            let p = paths.clone();
                            self.delete_confirmed(p);
                            done = Done::Close;
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::ConfirmEmptyTrash => {
                    ui.heading("Empty the trash?");
                    ui.label("Everything in the trash is deleted for good, on every drive.");
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(RichText::new("Empty").color(pal.crit)).stroke(egui::Stroke::new(1.0, pal.crit))).clicked() {
                            self.toast("Emptying the trash…", false);
                            self.in_background(|| match crate::trash::empty() {
                                Ok(()) => vec![crate::app::BgDone::Toast("The trash is empty".into(), false), crate::app::BgDone::Reload],
                                Err(e) => vec![crate::app::BgDone::Toast(e, true), crate::app::BgDone::Reload],
                            });
                            done = Done::Close;
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::Compress { paths, dir, name, fresh } => {
                    ui.heading("Compress to zip");
                    ui.label(plural(paths.len(), "item", "items"));
                    let r = name_field(ui, name, fresh, true);
                    let ok = r.lost_focus() && enter(ui);
                    ui.horizontal(|ui| {
                        if ui.button("Compress").clicked() || ok {
                            let mut n = name.trim().to_string();
                            if !n.to_lowercase().ends_with(".zip") {
                                n.push_str(".zip");
                            }
                            let spec =
                                Spec { op: Op::Compress { name: n }, sources: paths.clone(), dest: dir.clone(), verify: false, policy: self.cfg.conflict };
                            self.start_job(spec);
                            done = Done::Close;
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::SelectPattern { add, pattern, fresh } => {
                    ui.heading(if *add { "Select by pattern" } else { "Deselect by pattern" });
                    ui.label(RichText::new("Wildcards * and ?, several patterns separated by ;").color(pal.subtle));
                    let r = name_field(ui, pattern, fresh, false);
                    let ok = r.lost_focus() && enter(ui);
                    ui.horizontal(|ui| {
                        if ui.button(if *add { "Select" } else { "Deselect" }).clicked() || ok {
                            let (p, a) = (pattern.clone(), *add);
                            self.pane_mut().select_pattern(&p, a);
                            done = Done::Close;
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::CopyTo { op, paths, dest, verify, fresh } => {
                    ui.heading(if *op == Op::Copy { "Copy to" } else { "Move to" });
                    ui.label(plural(paths.len(), "item", "items"));
                    let r = name_field(ui, dest, fresh, false);
                    ui.checkbox(verify, "Verify the copy (reads it back, xxh3)");
                    let ok = r.lost_focus() && enter(ui);
                    ui.horizontal(|ui| {
                        if ui.button(if *op == Op::Copy { "Copy" } else { "Move" }).clicked() || ok {
                            let d = crate::fsx::expand_tilde(dest);
                            let spec = Spec { op: op.clone(), sources: paths.clone(), dest: d, verify: *verify, policy: self.cfg.conflict };
                            self.start_job(spec);
                            done = Done::Close;
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::DropMenu { target, paths } => {
                    ui.heading(format!("{} to “{}”", plural(paths.len(), "item", "items"), target.file_name().unwrap_or_default().to_string_lossy()));
                    ui.horizontal(|ui| {
                        let mut pick = None;
                        if ui.button("Move here").clicked() {
                            pick = Some((Op::Move, false));
                        }
                        if ui.button("Copy here").clicked() {
                            pick = Some((Op::Copy, false));
                        }
                        if ui.button("Copy here with verification").clicked() {
                            pick = Some((Op::Copy, true));
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                        if let Some((op, verify)) = pick {
                            let spec = Spec { op, sources: paths.clone(), dest: target.clone(), verify, policy: self.cfg.conflict };
                            self.start_job(spec);
                            done = Done::Close;
                        }
                    });
                }
                Dialog::OpenWith { files, apps, all, filter, apps_all } => {
                    ui.heading("Open with");
                    let mime = files.first().map(|f| crate::open::mime_of(f, false)).unwrap_or_default();
                    ui.label(RichText::new(&mime).color(pal.subtle));
                    ui.add(egui::TextEdit::singleline(filter).hint_text("Filter the applications"));
                    if *all && apps_all.is_empty() {
                        *apps_all = crate::open::all_apps();
                    }
                    let list: &Vec<crate::open::App> = if *all { apps_all } else { apps };
                    let f = filter.to_lowercase();
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        for a in list.iter().filter(|a| f.is_empty() || a.name.to_lowercase().contains(&f)) {
                            if ui.add(egui::Button::new(&a.name).frame(false).min_size(Vec2::new(360.0, 24.0))).on_hover_text(&a.exec).clicked() {
                                if let Err(e) = crate::open::launch(a, files) {
                                    self.toast(e, true);
                                }
                                done = Done::Close;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        if !*all && ui.button("All applications…").clicked() {
                            *all = true;
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::BatchRename(br) => {
                    ui.heading(format!("Rename {}", plural(br.items.len(), "item", "items")));
                    egui::Grid::new("br").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        ui.label("Name");
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut br.mask));
                        ui.end_row();
                        ui.label("");
                        ui.label(
                            RichText::new("[N] name  [N2-5] part  [E] extension  [C] counter  [D] date  [T] time  [P] folder").size(11.5).color(pal.subtle),
                        );
                        ui.end_row();
                        ui.label("Find");
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut br.find));
                        ui.end_row();
                        ui.label("Replace with");
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut br.replace));
                        ui.end_row();
                        ui.label("Case");
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut br.case, Case::Keep, "Keep");
                            ui.radio_value(&mut br.case, Case::Lower, "lower");
                            ui.radio_value(&mut br.case, Case::Upper, "UPPER");
                            ui.radio_value(&mut br.case, Case::Title, "Title");
                        });
                        ui.end_row();
                        ui.label("Counter");
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut br.start).prefix("from "));
                            ui.add(egui::DragValue::new(&mut br.step).prefix("step ").range(1..=1000));
                            ui.add(egui::DragValue::new(&mut br.digits).prefix("digits ").range(1..=8));
                        });
                        ui.end_row();
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        egui::Grid::new("br-prev").num_columns(3).striped(true).show(ui, |ui| {
                            for i in 0..br.items.len() {
                                let new = br.new_name(i);
                                let same = new == br.items[i].name;
                                ui.label(RichText::new(&br.items[i].name).color(pal.subtle));
                                ui.label("→");
                                ui.label(RichText::new(new).color(if same { pal.subtle } else { pal.t_green }));
                                ui.end_row();
                            }
                        });
                    });
                    let problem = br.problem();
                    if let Some(p) = &problem {
                        ui.label(RichText::new(p).color(pal.crit));
                    }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(problem.is_none(), egui::Button::new("Rename")).clicked() {
                            match br.apply() {
                                Ok(pairs) => {
                                    let n = pairs.len();
                                    let sel: Vec<PathBuf> = pairs.iter().map(|(_, t)| t.clone()).collect();
                                    self.undo.push(crate::app::Undo::Renamed(pairs));
                                    self.pane_mut().select_after = Some(sel);
                                    self.toast(format!("Renamed {}", plural(n, "item", "items")), false);
                                }
                                Err(e) => self.toast(e, true),
                            }
                            done = Done::Close;
                        }
                        if ui.button("Cancel").clicked() {
                            done = Done::Close;
                        }
                    });
                }
            }
        });
        // a click on the shade closes only the dialogs without anything typed in them
        let typed = matches!(
            dialog,
            Dialog::NewFolder { .. } | Dialog::Compress { .. } | Dialog::CopyTo { .. } | Dialog::BatchRename(_) | Dialog::SelectPattern { .. }
        );
        if modal.should_close() && !typed {
            done = Done::Close;
        }
        if let Done::Keep = done {
            // an action inside may have opened another dialog; keep that one
            if matches!(self.dialog, Dialog::None) {
                self.dialog = dialog;
            }
        }
    }
}
