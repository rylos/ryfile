//! The transfers: a ring in the status bar, a drawer with every job, and the detail
//! window with speed chart, ETA, pause, speed limit and the conflict question.

use crate::app::App;
use crate::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, Vec2};
use crate::widgets;
use crate::fsx;
use crate::i18n::{mark, tr, trf};
use crate::jobs::{Answer, Job, Progress, Status};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

const LIMITS: &[(u64, &str)] = &[
    (0, mark("No limit")),
    (1 << 20, "1 MiB/s"),
    (5 << 20, "5 MiB/s"),
    (10 << 20, "10 MiB/s"),
    (25 << 20, "25 MiB/s"),
    (50 << 20, "50 MiB/s"),
    (100 << 20, "100 MiB/s"),
    (250 << 20, "250 MiB/s"),
];

fn speed(b: f64) -> String {
    format!("{}/s", fsx::human(b as u64))
}

fn eta(s: f64) -> String {
    crate::media::clock(s)
}

fn status_text(p: &Progress) -> String {
    match &p.status {
        Status::Queued => tr("Waiting for another transfer").into(),
        Status::Scanning => trf("Counting… {} items", &[&fsx::human_count(p.total_files)]),
        Status::Running if p.paused => tr("Paused").into(),
        Status::Running => match p.eta() {
            Some(e) => trf("{} · {} left", &[&speed(p.speed()), &eta(e)]),
            None => speed(p.speed()),
        },
        Status::Verifying => tr("Verifying").into(),
        Status::Waiting => tr("Waiting for your answer").into(),
        Status::Done => trf("Done in {}", &[&eta(p.elapsed() as f64)]),
        Status::Failed(e) => trf("Finished with {}", &[e]),
        Status::Cancelled => tr("Cancelled").into(),
    }
}

impl App {
    /// rynas's transfers button in the tab bar (`.xfer-btn`): a 34 px button, the ring of
    /// the progress of the running transfers around its icon, their number in a badge
    /// (amber when one waits for an answer or is paused, red when one failed).
    pub fn transfer_button(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let pal = self.pal;
        let active: Vec<Arc<Job>> = self.jobs.jobs.iter().filter(|j| !j.prog.lock().unwrap().status.finished()).cloned().collect();
        let failed = self.jobs.jobs.iter().filter(|j| matches!(j.prog.lock().unwrap().status, Status::Failed(_))).count();
        let (mut done, mut total) = (0u64, 0u64);
        let mut waiting = false;
        for j in &active {
            let p = j.prog.lock().unwrap();
            done += p.done_bytes;
            total += p.total_bytes;
            waiting |= p.conflict.is_some() || p.paused;
        }
        let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
        let resp = ui.interact(rect, ui.scope_id().with("xfer-btn"), Sense::click());
        let painter = ui.painter();
        if resp.hovered() {
            painter.rect_filled(rect, CornerRadius::same(8), pal.surface2);
        }
        let on = !active.is_empty();
        let fg = if on {
            pal.accent
        } else if resp.hovered() {
            pal.text
        } else {
            pal.muted
        };
        let c = rect.center();
        if on {
            painter.circle_stroke(c, 11.7, Stroke::new(2.4, pal.surface3));
            ring(painter, c, 11.7, frac, pal.accent);
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        crate::widgets::glyph(painter, c, 15.0, crate::ui::G_TRANSFER, fg);
        let badge = if on {
            Some((active.len(), if waiting { pal.warn } else { pal.accent }))
        } else if failed > 0 {
            Some((failed, pal.crit))
        } else {
            None
        };
        if let Some((n, bg)) = badge {
            let text = n.to_string();
            let g = painter.layout_no_wrap(text, crate::widgets::bold(10.0), pal.on_accent);
            let w = (g.size().x + 8.0).max(16.0);
            let b = Rect::from_min_size(Pos2::new(rect.right() - w, rect.top() + 1.0), Vec2::new(w, 16.0));
            painter.rect_filled(b, CornerRadius::same(8), bg);
            painter.galley(b.center() - g.size() / 2.0, g, pal.on_accent);
        }
        if resp.on_hover_text(tr("Transfers (Ctrl+J)")).clicked() {
            self.drawer_open = !self.drawer_open;
        }
    }

    pub fn draw_transfers(&mut self, ctx: &egui::Context) {
        let pal = self.pal;
        if self.drawer_open {
            self.draw_drawer(ctx);
        }
        let Some(id) = self.job_window else { return };
        let Some(job) = self.jobs.jobs.iter().find(|j| j.id == id).cloned() else {
            self.job_window = None;
            return;
        };
        let p = job.snapshot();
        let mut close = false;
        let frame = widgets::dlg_frame(&pal).corner_radius(CornerRadius::same(14));
        egui::Window::new(&job.title)
            .id(egui::Id::unique(("job", id)))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().center() - Vec2::new(260.0, 260.0))
            .fixed_size([520.0, 0.0])
            .frame(frame)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                // the head (`.xf-head`): the operation's tile, the title and its state, the route
                egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 0 }).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 9.0;
                        widgets::icon_tile(ui, &pal, op_glyph(&job.spec.op), widgets::Tone::Accent, 28.0);
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width() - 38.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (t, tone) = chip_of(&p);
                                ui.add(egui::Label::new(RichText::new(&job.title).font(widgets::bold(14.0)).color(pal.text)).truncate());
                                widgets::chip(ui, &pal, t, tone);
                            });
                            ui.add_space(1.0);
                            ui.add(egui::Label::new(RichText::new(route(&job)).size(11.5).family(egui::FontFamily::Monospace).color(pal.muted)).truncate());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            close = widgets::icon_btn_sized(ui, &pal, crate::ui::G_CLOSE, tr("Close"), true, false, 28.0).clicked();
                        });
                    });
                });
                egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 0 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // the percentage, big, the data and items on the right (`.xf-pct`)
                    let overall = if p.status == Status::Done { 1.0 } else { p.fraction() };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        ui.label(RichText::new(format!("{:.0}", overall * 100.0)).font(widgets::bold(22.0)).color(pal.text));
                        ui.label(RichText::new("%").font(widgets::bold(12.0)).color(pal.muted));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Max), |ui| {
                            ui.vertical(|ui| {
                                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                                    ui.label(RichText::new(trf("{} of {}", &[&fsx::human(p.done_bytes), &fsx::human(p.total_bytes)])).size(12.5).family(egui::FontFamily::Name("bold".into())).color(pal.text));
                                    ui.label(RichText::new(trf("{} of {} items", &[&fsx::human_count(p.done_files), &fsx::human_count(p.total_files)])).size(11.0).color(pal.muted));
                                });
                            });
                        });
                    });
                    ui.add_space(4.0);
                    let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
                    widgets::pbar(ui, &pal, bar, overall, bar_state(&p));
                    ui.add_space(3.0);
                    ui.label(RichText::new(status_text(&p)).size(11.0).color(pal.muted));
                    ui.add_space(6.0);
                    chart(ui, &p, &pal);
                    ui.add_space(6.0);
                    // the figures (`.xf-stats`): three to a row, small capitals over the value
                    let mut stats: Vec<(&str, String, bool)> = vec![
                        (tr("Speed"), speed(p.speed()), true),
                        (tr("Average"), speed(p.average()), false),
                        (tr("Peak"), speed(p.peak), false),
                        (tr("Elapsed"), eta(p.elapsed() as f64), false),
                        (tr("Remaining"), p.eta().filter(|_| !p.status.finished()).map(eta).unwrap_or_else(|| "—".into()), false),
                        (tr("Items"), trf("{} of {}", &[&fsx::human_count(p.done_files), &fsx::human_count(p.total_files)]), false),
                    ];
                    if p.skipped > 0 || p.verify_bytes > 0 {
                        stats.push((tr("Skipped"), fsx::human_count(p.skipped), false));
                        stats.push((tr("Verified"), fsx::human(p.verify_bytes), false));
                    }
                    let w = (ui.available_width() - 8.0) / 3.0;
                    for row in stats.chunks(3) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for (k, v, hl) in row {
                                stat(ui, &pal, w, k, v, *hl);
                            }
                        });
                        ui.add_space(4.0);
                    }
                    // the item being copied (`.xf-current`)
                    if !p.current.is_empty() && !p.status.finished() {
                        ui.add_space(2.0);
                        egui::Frame::NONE.fill(pal.surface2).stroke(Stroke::new(1.0, pal.border)).corner_radius(CornerRadius::same(7)).inner_margin(egui::Margin::symmetric(9, 5)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let name = std::path::Path::new(&p.current).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.current.clone());
                            ui.add(egui::Label::new(RichText::new(name).font(widgets::bold(13.0)).color(pal.text)).truncate());
                            ui.add(egui::Label::new(RichText::new(&p.current).size(10.5).family(egui::FontFamily::Monospace).color(pal.subtle)).truncate());
                            if p.cur_size > 0 && p.total_files > 1 {
                                ui.add_space(4.0);
                                let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 5.0), Sense::hover());
                                widgets::pbar(ui, &pal, bar, p.cur_done as f32 / p.cur_size.max(1) as f32, bar_state(&p));
                            }
                        });
                    }
                    if let Some(c) = &p.conflict {
                        ui.add_space(8.0);
                        egui::Frame::NONE.fill(pal.warn_soft()).stroke(Stroke::new(1.0, pal.warn)).corner_radius(CornerRadius::same(10)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(tr("This name exists already")).font(widgets::bold(14.0)).color(pal.warn));
                            ui.add(egui::Label::new(RichText::new(c.dst.display().to_string()).font(widgets::bold(13.0)).color(pal.text)).wrap());
                            ui.add(egui::Label::new(RichText::new(trf("from {}", &[&c.src.parent().map(|p| p.display().to_string()).unwrap_or_default()])).size(11.5).color(pal.subtle)).wrap());
                            ui.add_space(8.0);
                            let half = (ui.available_width() - 8.0) / 2.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                cmp_card(ui, &pal, half, tr("New"), c.src_size, c.src_mtime, c.src_mtime > c.dst_mtime);
                                cmp_card(ui, &pal, half, tr("Existing"), c.dst_size, c.dst_mtime, c.dst_mtime > c.src_mtime);
                            });
                            let all_id = egui::Id::unique(("apply-all", id));
                            let mut all = ui.ctx().data(|d| d.get_temp::<bool>(all_id)).unwrap_or(false);
                            widgets::check(ui, &pal, &mut all, tr("Do the same for the next conflicts"));
                            ui.ctx().data_mut(|d| d.insert_temp(all_id, all));
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                if widgets::btn(ui, &pal, None, tr("Overwrite"), widgets::Btn::Danger, true, true).clicked() {
                                    job.answer(Answer::Overwrite, all);
                                }
                                if widgets::btn(ui, &pal, None, tr("Skip"), widgets::Btn::Normal, true, true).clicked() {
                                    job.answer(Answer::Skip, all);
                                }
                                if widgets::btn(ui, &pal, None, tr("Keep both"), widgets::Btn::Primary, true, true).clicked() {
                                    job.answer(Answer::Rename, all);
                                }
                                if widgets::btn(ui, &pal, None, tr("Replace if newer"), widgets::Btn::Normal, true, true).clicked() {
                                    job.answer(Answer::Newer, all);
                                }
                            });
                        });
                    }
                    if !p.errors.is_empty() {
                        ui.add_space(8.0);
                        egui::Frame::NONE.stroke(Stroke::new(1.0, pal.crit_soft())).corner_radius(CornerRadius::same(9)).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(trf("{} errors", &[&p.errors.len()])).font(widgets::bold(12.5)).color(pal.crit));
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                                for (path, e) in &p.errors {
                                    ui.add(egui::Label::new(RichText::new(path.display().to_string()).size(12.0).family(egui::FontFamily::Monospace).color(pal.text)).truncate());
                                    ui.add(egui::Label::new(RichText::new(e).size(12.0).color(pal.crit)).wrap());
                                    ui.add_space(3.0);
                                }
                            });
                        });
                    }
                });
                // the foot (`.xf-foot`): the speed limit on the left, the actions on the right
                egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 8, bottom: 10 }).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if !p.status.finished() {
                            ui.label(RichText::new(tr("Limit")).size(12.0).color(pal.muted));
                            let mut cur = job.limit.load(Ordering::Relaxed);
                            let opts: Vec<(u64, &str)> = LIMITS.iter().map(|(v, l)| (*v, tr(l))).collect();
                            if widgets::select(ui, &pal, ("limit", id), &mut cur, &opts, 130.0) {
                                job.limit.store(cur, Ordering::Relaxed);
                                self.limit = cur;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !p.status.finished() {
                                if widgets::btn(ui, &pal, Some("@stop"), tr("Cancel"), widgets::Btn::Danger, true, true).clicked() {
                                    job.cancel();
                                }
                                if p.paused {
                                    if widgets::btn(ui, &pal, Some("@play"), tr("Resume"), widgets::Btn::Normal, true, true).clicked() {
                                        job.set_paused(false);
                                    }
                                } else if widgets::btn(ui, &pal, Some("@pause"), tr("Pause"), widgets::Btn::Normal, true, true).clicked() {
                                    job.set_paused(true);
                                }
                            } else {
                                if widgets::btn(ui, &pal, None, tr("Close"), widgets::Btn::Normal, true, true).clicked() {
                                    close = true;
                                }
                                if let Some(r) = &p.result_path
                                    && widgets::btn(ui, &pal, None, tr("Show"), widgets::Btn::Primary, true, true).clicked()
                                    && let Some(parent) = r.parent()
                                {
                                    self.navigate(crate::pane::Loc::Dir(parent.to_path_buf()));
                                    self.pane_mut().select_after = Some(vec![r.clone()]);
                                }
                            }
                        });
                    });
                });
                if !p.status.finished() {
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
            });
        if close {
            self.job_window = None;
        }
    }

    /// rynas's transfers drawer (`.xfer-drawer`): under the tab bar on the right, a card for
    /// each transfer (its operation, title, state, a thin bar, data and speed).
    fn draw_drawer(&mut self, ctx: &egui::Context) {
        let pal = self.pal;
        let mut close = false;
        let max_h = ctx.content_rect().height() - 60.0;
        let frame = egui::Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.border_strong))
            .corner_radius(CornerRadius::same(12))
            .shadow(egui::Shadow { offset: [0, 10], blur: 40, spread: 0, color: Color32::from_black_alpha(if pal.dark { 140 } else { 46 }) });
        egui::Area::new(egui::Id::unique("transfers-drawer")).order(egui::Order::Foreground).anchor(Align2::RIGHT_TOP, Vec2::new(-10.0, 44.0)).show(ctx, |ui| {
            frame.show(ui, |ui| {
                ui.set_width(400.0);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                // the head: the title, clear and close
                let head = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr("Transfers")).font(widgets::bold(14.0)).color(pal.text));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            close = widgets::icon_btn_sized(ui, &pal, crate::ui::G_CLOSE, tr("Close"), true, false, 28.0).clicked();
                            if self.jobs.jobs.iter().any(|j| j.prog.lock().unwrap().status.finished()) && widgets::btn(ui, &pal, None, tr("Clear finished"), widgets::Btn::Ghost, true, true).clicked() {
                                self.jobs.clear_finished();
                            }
                        });
                    });
                });
                let r = head.response.rect;
                ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0, pal.border));
                if self.jobs.jobs.is_empty() {
                    ui.add_space(28.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new(tr("No transfers")).color(pal.subtle)));
                    ui.add_space(28.0);
                    return;
                }
                egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| {
                    egui::Frame::NONE.inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        for j in self.jobs.jobs.clone().iter().rev() {
                            if job_card(ui, &pal, j) {
                                self.job_window = Some(j.id);
                            }
                        }
                    });
                });
            });
        });
        if close {
            self.drawer_open = false;
        }
    }
}

/// The glyph of a transfer's operation.
fn op_glyph(op: &crate::jobs::Op) -> &'static str {
    use crate::jobs::Op;
    match op {
        Op::Copy => "@copy",
        Op::Move => "@move",
        Op::Trash | Op::Delete => "@trash",
        Op::Compress { .. } | Op::Extract { .. } => "@archive",
        Op::Sync { .. } => "@refresh",
    }
}

/// From where to where: the first source's folder and the destination.
fn route(job: &Job) -> String {
    let from = job.spec.sources.first().and_then(|s| s.parent()).map(crate::vfs::display).unwrap_or_default();
    if job.spec.dest.as_os_str().is_empty() { from } else { format!("{from}  →  {}", crate::vfs::display(&job.spec.dest)) }
}

/// A transfer's state chip (`.chip.running`, `.paused`, `.done`…).
fn chip_of(p: &Progress) -> (&'static str, widgets::ChipTone) {
    use widgets::ChipTone::*;
    match &p.status {
        Status::Queued => (tr("queued"), Warn),
        Status::Waiting => (tr("needs you"), Warn),
        Status::Done => (tr("complete"), Ok),
        Status::Failed(_) => (tr("failed"), Crit),
        Status::Cancelled => (tr("canceled"), Crit),
        _ if p.paused => (tr("paused"), Warn),
        _ => (tr("running"), Accent),
    }
}

fn bar_state(p: &Progress) -> widgets::Bar {
    match &p.status {
        Status::Done => widgets::Bar::Done,
        Status::Failed(_) | Status::Cancelled => widgets::Bar::Failed,
        Status::Waiting => widgets::Bar::Paused,
        _ if p.paused => widgets::Bar::Paused,
        _ => widgets::Bar::Running,
    }
}

/// A figure of the transfer window (`.stat`).
fn stat(ui: &mut egui::Ui, pal: &crate::theme::Palette, w: f32, k: &str, v: &str, hl: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 36.0), Sense::hover());
    ui.painter().rect(rect, CornerRadius::same(7), pal.surface2, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    let g = widgets::caps(ui, k, 9.0, 0.05, pal.subtle, false);
    ui.painter().galley(rect.left_top() + Vec2::new(7.0, 4.0), g, pal.subtle);
    let painter = ui.painter_at(rect.shrink(2.0));
    painter.text(rect.left_top() + Vec2::new(7.0, 18.0), Align2::LEFT_TOP, v, widgets::bold(12.5), if hl { pal.accent } else { pal.text });
}

/// One side of a name conflict (`.cmp > div`): its size and date, "newer" in green.
#[allow(clippy::too_many_arguments)]
fn cmp_card(ui: &mut egui::Ui, pal: &crate::theme::Palette, w: f32, title: &str, size: u64, mtime: i64, newer: bool) {
    egui::Frame::NONE.fill(pal.surface).stroke(Stroke::new(1.0, pal.border)).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(w - 22.0);
        ui.horizontal(|ui| {
            let g = widgets::caps(ui, title, 10.5, 0.05, pal.subtle, false);
            let (r, _) = ui.allocate_exact_size(g.size(), Sense::hover());
            ui.painter().galley(r.min, g, pal.subtle);
            if newer {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(tr(" newer").trim()).font(widgets::bold(10.5)).color(pal.ok));
                });
            }
        });
        ui.add_space(3.0);
        ui.label(RichText::new(fsx::human(size)).size(12.5).color(pal.text));
        ui.label(RichText::new(fsx::iso_date(mtime)).size(12.5).color(if newer { pal.ok } else { pal.text }));
    });
}

/// A transfer's card in the drawer (`.jcard`); true when clicked.
fn job_card(ui: &mut egui::Ui, pal: &crate::theme::Palette, j: &Job) -> bool {
    let p = j.snapshot();
    let id = ui.scope_id().with(("jcard", j.id));
    let hovered = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let out = egui::Frame::NONE
        .fill(pal.surface2)
        .stroke(Stroke::new(1.0, if hovered { pal.border_strong } else { pal.border }))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 9.0;
                widgets::icon_tile(ui, pal, op_glyph(&j.spec.op), widgets::Tone::Accent, 28.0);
                let (t, tone) = chip_of(&p);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - 80.0);
                    ui.add(egui::Label::new(RichText::new(&j.title).font(widgets::bold(13.3)).color(pal.text)).truncate());
                    ui.add(egui::Label::new(RichText::new(status_text(&p)).size(12.0).color(pal.subtle)).truncate());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    widgets::chip(ui, pal, t, tone);
                });
            });
            ui.add_space(8.0);
            let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 5.0), Sense::hover());
            widgets::pbar(ui, pal, bar, if p.status == Status::Done { 1.0 } else { p.fraction() }, bar_state(&p));
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(trf("{} of {}", &[&fsx::human(p.done_bytes), &fsx::human(p.total_bytes)])).size(11.5).color(pal.muted));
                if !p.status.finished() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(speed(p.speed())).size(11.5).color(pal.muted));
                    });
                }
            });
        });
    let r = ui.interact(out.response.rect, id.with("click"), Sense::click());
    ui.ctx().data_mut(|d| d.insert_temp(id, r.hovered()));
    r.clicked()
}

fn ring(painter: &egui::Painter, c: Pos2, r: f32, frac: f32, color: Color32) {
    let n = (frac * 48.0).ceil() as usize;
    if n == 0 {
        return;
    }
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + frac * std::f32::consts::TAU * i as f32 / n as f32;
            Pos2::new(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    painter.add(Shape::line(pts, Stroke::new(2.4, color)));
}

/// The speed over time, a point per real sample, skipped stretches dashed.
fn chart(ui: &mut egui::Ui, p: &Progress, pal: &crate::theme::Palette) {
    // `.xf-chart`: 104 px on the page's background, a border, 8 px corners
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 104.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect(rect, CornerRadius::same(8), pal.bg, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    if p.samples.len() < 2 {
        return;
    }
    let tmax = p.samples.last().map(|s| s.t).unwrap_or(1.0).max(1.0);
    let vmax = p.samples.iter().map(|s| s.speed).fold(1.0, f64::max) * 1.15;
    let inner = rect.shrink2(Vec2::new(6.0, 8.0));
    let pt = |t: f32, v: f64| Pos2::new(inner.left() + inner.width() * (t / tmax), inner.bottom() - inner.height() * (v / vmax) as f32);
    // fill under the line
    let mut poly = vec![Pos2::new(inner.left(), inner.bottom())];
    for s in &p.samples {
        poly.push(pt(s.t, s.speed));
    }
    poly.push(Pos2::new(pt(tmax, 0.0).x, inner.bottom()));
    let fill = pal.accent.gamma_multiply(0.18);
    for w in 1..poly.len() - 1 {
        let a = poly[w];
        let b = poly[w + 1];
        if b.x <= a.x {
            continue;
        }
        let quad = vec![a, b, Pos2::new(b.x, inner.bottom()), Pos2::new(a.x, inner.bottom())];
        painter.add(Shape::convex_polygon(quad, fill, Stroke::NONE));
    }
    for w in p.samples.windows(2) {
        let (a, b) = (pt(w[0].t, w[0].speed), pt(w[1].t, w[1].speed));
        if w[1].free {
            painter.add(Shape::dashed_line(&[a, b], Stroke::new(1.5, pal.subtle), 4.0, 3.0));
        } else {
            painter.line_segment([a, b], Stroke::new(1.8, pal.accent));
        }
    }
    painter.text(rect.right_top() + Vec2::new(-8.0, 6.0), Align2::RIGHT_TOP, speed(vmax / 1.15), FontId::proportional(11.0), pal.subtle);
    let avg = p.average();
    if avg > 0.0 {
        let y = pt(0.0, avg).y;
        painter.add(Shape::dashed_line(
            &[Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)],
            Stroke::new(1.0, pal.t_green.gamma_multiply(0.6)),
            6.0,
            4.0,
        ));
    }
}
