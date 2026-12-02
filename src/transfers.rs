//! The transfers: a ring in the status bar, a drawer with every job, and the detail
//! window with speed chart, ETA, pause, speed limit and the conflict question.

use crate::app::App;
use crate::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, Vec2};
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
            let mut open = true;
            egui::Window::new(tr("Transfers"))
                .id(egui::Id::unique("transfers-drawer"))
                .open(&mut open)
                .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-12.0, -36.0))
                .default_width(380.0)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    if self.jobs.jobs.is_empty() {
                        ui.label(RichText::new(tr("No transfers")).color(pal.subtle));
                    }
                    egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                        for j in self.jobs.jobs.clone().iter().rev() {
                            let p = j.snapshot();
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(360.0, 46.0), Sense::click());
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, CornerRadius::same(6), pal.surface_hover);
                            }
                            let painter = ui.painter_at(rect);
                            painter.text(rect.left_top() + Vec2::new(8.0, 6.0), Align2::LEFT_TOP, &j.title, FontId::proportional(13.0), pal.text);
                            let bar = Rect::from_min_size(rect.left_top() + Vec2::new(8.0, 26.0), Vec2::new(rect.width() - 16.0, 4.0));
                            painter.rect_filled(bar, CornerRadius::same(2), pal.bg_sunken);
                            let mut f = bar;
                            f.set_width(bar.width() * if p.status == Status::Done { 1.0 } else { p.fraction() });
                            let col = match p.status {
                                Status::Failed(_) => pal.crit,
                                Status::Done => pal.ok,
                                Status::Waiting => pal.warn,
                                _ if p.paused => pal.warn,
                                _ => pal.accent,
                            };
                            painter.rect_filled(f, CornerRadius::same(2), col);
                            painter.text(rect.left_top() + Vec2::new(8.0, 33.0), Align2::LEFT_TOP, status_text(&p), FontId::proportional(11.5), pal.subtle);
                            if resp.clicked() {
                                self.job_window = Some(j.id);
                            }
                        }
                    });
                    ui.add_space(4.0);
                    if self.jobs.jobs.iter().any(|j| j.prog.lock().unwrap().status.finished()) && ui.button(tr("Clear finished")).clicked() {
                        self.jobs.clear_finished();
                    }
                });
            self.drawer_open = open;
        }
        let Some(id) = self.job_window else { return };
        let Some(job) = self.jobs.jobs.iter().find(|j| j.id == id).cloned() else {
            self.job_window = None;
            return;
        };
        let p = job.snapshot();
        let mut open = true;
        egui::Window::new(RichText::new(&job.title).strong()).id(egui::Id::unique(("job", id))).open(&mut open).default_width(520.0).collapsible(false).show(
            ctx,
            |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(RichText::new(status_text(&p)).color(pal.muted));
                if !p.current.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&p.current).strong()).truncate());
                }
                let overall = p.fraction();
                ui.add(
                    egui::ProgressBar::new(overall)
                        .desired_height(10.0)
                        .fill(if p.paused { pal.warn } else { pal.accent })
                        .text(format!("{:.1}%", overall * 100.0)),
                );
                if p.cur_size > 0 && p.total_files > 1 {
                    ui.add(egui::ProgressBar::new(p.cur_done as f32 / p.cur_size.max(1) as f32).desired_height(4.0).fill(pal.t_cyan));
                }
                chart(ui, &p, &pal);
                egui::Grid::new(("job-grid", id)).num_columns(4).spacing([16.0, 4.0]).show(ui, |ui| {
                    let k = |ui: &mut egui::Ui, s: &str| {
                        ui.label(RichText::new(s).color(pal.subtle).size(12.0));
                    };
                    k(ui, tr("Data"));
                    ui.label(trf("{} of {}", &[&fsx::human(p.done_bytes), &fsx::human(p.total_bytes)]));
                    k(ui, tr("Items"));
                    ui.label(trf("{} of {}", &[&fsx::human_count(p.done_files), &fsx::human_count(p.total_files)]));
                    ui.end_row();
                    k(ui, tr("Speed"));
                    ui.label(speed(p.speed()));
                    k(ui, tr("Average"));
                    ui.label(speed(p.average()));
                    ui.end_row();
                    k(ui, tr("Peak"));
                    ui.label(speed(p.peak));
                    k(ui, tr("Time"));
                    ui.label(match p.eta() {
                        Some(e) if !p.status.finished() => trf("{} · {} left", &[&eta(p.elapsed() as f64), &eta(e)]),
                        _ => eta(p.elapsed() as f64),
                    });
                    ui.end_row();
                    if p.skipped > 0 || p.verify_bytes > 0 {
                        k(ui, tr("Skipped"));
                        ui.label(fsx::human_count(p.skipped));
                        k(ui, tr("Verified"));
                        ui.label(fsx::human(p.verify_bytes));
                        ui.end_row();
                    }
                });
                if let Some(c) = &p.conflict {
                    ui.separator();
                    ui.label(RichText::new(tr("This name exists already")).strong().color(pal.warn));
                    ui.add(egui::Label::new(RichText::new(c.dst.display().to_string()).size(12.0)).wrap());
                    ui.add(
                        egui::Label::new(
                            RichText::new(trf("from {}", &[&c.src.parent().map(|p| p.display().to_string()).unwrap_or_default()])).size(11.5).color(pal.subtle),
                        )
                        .wrap(),
                    );
                    egui::Grid::new(("conf", id)).num_columns(3).spacing([16.0, 2.0]).show(ui, |ui| {
                        ui.label("");
                        ui.label(RichText::new(tr("Size")).color(pal.subtle));
                        ui.label(RichText::new(tr("Modified")).color(pal.subtle));
                        ui.end_row();
                        let newer = |a: i64, b: i64| if a > b { RichText::new(tr(" newer")).color(pal.ok) } else { RichText::new("") };
                        ui.label(tr("New"));
                        ui.label(fsx::human(c.src_size));
                        ui.horizontal(|ui| {
                            ui.label(fsx::iso_date(c.src_mtime));
                            ui.label(newer(c.src_mtime, c.dst_mtime));
                        });
                        ui.end_row();
                        ui.label(tr("Existing"));
                        ui.label(fsx::human(c.dst_size));
                        ui.horizontal(|ui| {
                            ui.label(fsx::iso_date(c.dst_mtime));
                            ui.label(newer(c.dst_mtime, c.src_mtime));
                        });
                        ui.end_row();
                    });
                    let all_id = egui::Id::unique(("apply-all", id));
                    let mut all = ui.ctx().data(|d| d.get_temp::<bool>(all_id)).unwrap_or(false);
                    ui.checkbox(&mut all, tr("Do the same for the next conflicts"));
                    ui.ctx().data_mut(|d| d.insert_temp(all_id, all));
                    ui.horizontal(|ui| {
                        if ui.button(tr("Overwrite")).clicked() {
                            job.answer(Answer::Overwrite, all);
                        }
                        if ui.button(tr("Skip")).clicked() {
                            job.answer(Answer::Skip, all);
                        }
                        if ui.button(tr("Keep both")).clicked() {
                            job.answer(Answer::Rename, all);
                        }
                        if ui.button(tr("Replace if newer")).clicked() {
                            job.answer(Answer::Newer, all);
                        }
                    });
                }
                if !p.errors.is_empty() {
                    ui.separator();
                    egui::CollapsingHeader::new(RichText::new(trf("{} errors", &[&p.errors.len()])).color(pal.crit)).default_open(p.errors.len() < 6).show(
                        ui,
                        |ui| {
                            egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                                for (path, e) in &p.errors {
                                    ui.add(egui::Label::new(RichText::new(format!("{} — {e}", path.display())).size(12.0)).wrap());
                                }
                            });
                        },
                    );
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if !p.status.finished() {
                        if p.paused {
                            if ui.button(tr("Resume")).clicked() {
                                job.set_paused(false);
                            }
                        } else if ui.button(tr("Pause")).clicked() {
                            job.set_paused(true);
                        }
                        if ui.button(RichText::new(tr("Cancel")).color(pal.crit)).clicked() {
                            job.cancel();
                        }
                        let cur = job.limit.load(Ordering::Relaxed);
                        let label = LIMITS.iter().find(|(v, _)| *v == cur).map(|(_, l)| tr(l)).unwrap_or(tr("Custom"));
                        egui::ComboBox::from_id_salt(("limit", id)).selected_text(trf("Speed: {}", &[&label])).show_ui(ui, |ui| {
                            for (v, l) in LIMITS {
                                if ui.selectable_label(cur == *v, tr(l)).clicked() {
                                    job.limit.store(*v, Ordering::Relaxed);
                                    self.limit = *v;
                                }
                            }
                        });
                    } else {
                        if let Some(r) = &p.result_path
                            && ui.button(tr("Show")).clicked()
                            && let Some(parent) = r.parent()
                        {
                            self.navigate(crate::pane::Loc::Dir(parent.to_path_buf()));
                            self.pane_mut().select_after = Some(vec![r.clone()]);
                        }
                        if ui.button(tr("Close")).clicked() {
                            self.job_window = None;
                        }
                    }
                });
                if !p.status.finished() {
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
            },
        );
        if !open {
            self.job_window = None;
        }
    }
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
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 110.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(6), pal.bg_sunken.gamma_multiply(0.7));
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
