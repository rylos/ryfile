//! The transfers: a ring in the status bar, a drawer with every job, and the detail
//! window with speed chart, ETA, pause, speed limit and the conflict question.

use crate::app::App;
use crate::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, Vec2};
use crate::fsx;
use crate::i18n::{mark, tr, trf};
use crate::jobs::{Answer, Job, Progress, Status};
use crate::widgets;
use crate::xferchart::{self, Pt, Stats, duration, speed};
use crate::xferlist::QueueAct;
use crate::xfertext;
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

/// How a finished transfer ended: "Done in 1 min 05 s", "Finished with 2 errors".
fn end_text(p: &Progress) -> String {
    match &p.status {
        // the archive's password, asked below
        Status::Failed(e) if !p.locked.is_empty() && p.errors.is_empty() => e.clone(),
        Status::Failed(e) => trf("Finished with {}", &[e]),
        Status::Cancelled => tr("Cancelled").into(),
        _ => trf("Done in {}", &[&duration(p.active_ms())]),
    }
}

/// "14:05": a time of today, `ms` from now.
fn clock_in(ms: f64) -> String {
    let lt = fsx::local_time(fsx::now() + (ms / 1000.0).round() as i64);
    format!("{:02}:{:02}", lt.hour, lt.min)
}

/// The texts of the window, refreshed at a pace that can be read (rynas's `update`: at a
/// change of state at once, else with each new sample, or every second while none comes) while
/// the chart takes every sample.
#[derive(Clone, Default)]
pub struct Shown {
    key: String,
    at: f64,
    /// the time of the newest sample the texts were worked out at
    sample: u64,
    pct: String,
    done: String,
    of_total: String,
    files: String,
    /// next to the percentage: the time left and the end
    left: String,
    sub_l: String,
    sub_r: String,
    cells: Vec<(&'static str, String, bool)>,
}

impl Shown {
    fn of(p: &Progress, st: &Stats, counts: Option<(u64, u64)>, failed: u64, key: String, at: f64) -> Shown {
        let finished = p.status.finished();
        let scanning = p.status == Status::Scanning;
        let running = xferchart::running(p);
        let (done, of_total) = if st.by_bytes {
            (fsx::human(p.done_bytes), trf("of {}", &[&fsx::human(p.total_bytes)]))
        } else {
            (fsx::human_count(p.done_files), trf("of {}", &[&fsx::human_count(p.total_files)]))
        };
        // the files alone when they are listed, else folders too
        let files_done = counts.unwrap_or((p.done_files, p.total_files));
        let files = if scanning {
            trf("Scanning: {} files, {} found…", &[&fsx::human_count(p.total_files), &fsx::human(p.total_bytes)])
        } else if st.by_bytes && files_done.1 <= 1 {
            // one file: the data say it all
            String::new()
        } else if st.by_bytes {
            trf("{} of {} files", &[&fsx::human_count(files_done.0), &fsx::human_count(files_done.1)])
        } else {
            trf("{} items", &[&fsx::human_count(p.total_files)])
        };
        // what goes on is said under the figures (`xfertext::phase`); here, how it ended
        let sub_l = if finished { end_text(p) } else { String::new() };
        // what no verification will read (skipped, renamed) is left out of both numbers
        let mut notes = Vec::new();
        if st.verify && st.by_bytes {
            notes.push(trf("{} of {} verified", &[&fsx::human(p.verify_bytes), &fsx::human(p.total_bytes.saturating_sub(p.verify_skip))]));
        }
        // what failed is told apart
        let skipped = p.skipped.saturating_sub(failed);
        if skipped > 0 {
            notes.push(trf("{} skipped", &[&fsx::human_count(skipped)]));
        }
        let left = match p.finished.filter(|_| finished) {
            Some(f) => trf("ended at {}", &[&clock_in(-(f.elapsed().as_secs_f64() * 1000.0))]),
            None => xfertext::left(st.eta, scanning, clock_in),
        };
        let cells = vec![
            (
                tr("Speed"),
                if !running {
                    "—".into()
                } else if st.by_bytes {
                    speed(st.now)
                } else {
                    trf("{}/s", &[&xferchart::per_second(st.now)])
                },
                true,
            ),
            (tr("Average"), if st.by_bytes { speed(st.avg) } else { "—".into() }, false),
            (tr("Peak"), if st.by_bytes { speed(st.peak) } else { "—".into() }, false),
            (tr("Elapsed"), duration(st.elapsed), false),
        ];
        Shown {
            key,
            at,
            sample: last_sample(p),
            pct: xferchart::pct_text(st.pct, finished),
            done,
            of_total,
            files,
            left,
            sub_l,
            sub_r: notes.join(" · "),
            cells,
        }
    }
}

/// The chart's state between frames: where the head of the line has got, the scale and its
/// glide, the curve read once per sample, the texts.
#[derive(Default)]
pub struct JobView {
    pub id: u64,
    head: Option<Head>,
    y_show: Option<YGlide>,
    y_moving: bool,
    /// (top, step), the axis and the unit it was worked out for
    y_top: Option<((f64, f64), bool, bool)>,
    curve_key: (usize, u64, u64, bool),
    curve: Vec<Pt>,
    shown: Option<Shown>,
    /// the archive's password being typed (an extraction that wants it)
    password: String,
    /// "Close when done", for this window (None = the setting)
    close_at_end: Option<bool>,
    /// the window was open while the job was running: only then may it close by itself
    saw_running: bool,
    /// the list of the files is open, the one it last scrolled to; the queue is closed
    files_open: bool,
    files_at: Option<usize>,
    queue_closed: bool,
    /// Cancel was clicked with other jobs waiting: which ones, it asks
    ask_cancel: bool,
}

#[derive(Clone, Copy)]
struct Head {
    wall: f64,
    shown: f64,
    target: f64,
}

#[derive(Clone, Copy)]
struct YGlide {
    from: f64,
    to: f64,
    at: f64,
}

impl JobView {
    /// How far along the samples the line has got. It follows the samples and nothing else:
    /// its target is the second-newest point (the piece before it has both tangents, so a new
    /// sample reshapes nothing on screen) and it walks from one sample to the next at the pace
    /// they were taken, faster only when more than a sample and a half is waiting.
    fn head_time(&mut self, active: bool, pts: &[Pt], period: f64, wall: f64) -> f64 {
        let last = pts[pts.len() - 1].t;
        let target = if active { pts[pts.len().saturating_sub(2)].t } else { last };
        let c = self.head.get_or_insert(Head { wall, shown: if active { target - period } else { last }, target });
        c.target = target;
        let rate = ((target - c.shown) / (1.5 * period)).max(1.0);
        c.shown = (c.shown + (wall - c.wall).min(250.0) * rate).min(target);
        c.wall = wall;
        c.shown
    }

    /// The top of the scale on screen: it glides to `top` in 600 ms, easing out.
    fn shown_top(&mut self, top: f64, now: f64) -> f64 {
        let c = self.y_show.get_or_insert(YGlide { from: top, to: top, at: 0.0 });
        let at = |c: &YGlide| {
            let f = ((now - c.at) / 600.0).clamp(0.0, 1.0);
            c.from + (c.to - c.from) * (1.0 - (1.0 - f).powi(3))
        };
        if c.to != top {
            c.from = at(c);
            c.to = top;
            c.at = now;
        }
        self.y_moving = now - c.at < 600.0 && c.from != c.to;
        at(c)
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
        if self.job_view.id != id {
            self.job_view = JobView { id, ..Default::default() };
        }
        let p = job.snapshot();
        // worked out once per frame, for the bars, the numbers and the chart alike
        let st = xferchart::stats(&p, &job.spec.op, job.spec.verify);
        let finished = p.status.finished();
        let cancelling = job.cancel.load(Ordering::SeqCst) && !finished;
        // the chart takes every sample; the numbers change with each sample (every
        // SAMPLE_EVERY), as in the drawer's card, or at least every second while stalled
        let key = format!("{:?}/{}/{}", std::mem::discriminant(&p.status), p.paused, cancelling);
        let wall = ctx.input(|i| i.time) * 1000.0;
        let view = &mut self.job_view;
        if view.shown.as_ref().is_none_or(|s| s.key != key || s.sample != last_sample(&p) || wall - s.at >= TEXTS_AT_LEAST) {
            let (counts, failed) = {
                let f = job.files.lock().unwrap();
                (f.counts(), f.tally().2)
            };
            view.shown = Some(Shown::of(&p, &st, counts, failed, key, wall));
        }
        let shown = view.shown.clone().unwrap_or_default();
        let mut close = false;
        let mut retry: Option<String> = None;
        let mut again = false;
        let mut export: Option<bool> = None;
        let mut cancel_all = false;
        let mut queue_act = QueueAct::None;
        let mut axis_time = self.cfg.xfer_axis_time;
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
                // what is left of a low window, for the lists
                let room = ctx.content_rect().height() - 520.0;
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                // the head (`.xf-head`): the operation's tile, the title (cut short) and its
                // state, the route; the close button keeps its own place on the right
                egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 0 }).show(ui, |ui| {
                    close = head(ui, &pal, &job, &p);
                });
                // in a low window the middle scrolls: the head and the buttons stay in sight
                let middle = ctx.content_rect().height() - 140.0;
                egui::ScrollArea::vertical().id_salt("xf-body").max_height(middle).min_scrolled_height(middle).auto_shrink([false, true]).show(ui, |ui| {
                    egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 0 }).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // the percentage, big, the data and items on the right (`.xf-pct`)
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            ui.label(RichText::new(&shown.pct).font(widgets::tnum_bold(22.0)).color(pal.text));
                            ui.label(RichText::new("%").font(widgets::bold(12.0)).color(pal.muted));
                            if !shown.left.is_empty() {
                                ui.add_space(10.0);
                                ui.label(RichText::new(&shown.left).font(widgets::tnum_bold(12.5)).color(if finished { pal.muted } else { pal.accent }));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Max), |ui| {
                                ui.vertical(|ui| {
                                    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                                        let mut job = egui::text::LayoutJob::default();
                                        job.append(
                                            &shown.done,
                                            0.0,
                                            egui::TextFormat { font_id: widgets::tnum_bold(12.5), color: pal.text, ..Default::default() },
                                        );
                                        job.append(
                                            &shown.of_total,
                                            4.0,
                                            egui::TextFormat { font_id: widgets::tnum(12.5), color: pal.muted, ..Default::default() },
                                        );
                                        ui.label(job);
                                        if !shown.files.is_empty() {
                                            ui.label(RichText::new(&shown.files).font(widgets::tnum(11.0)).color(pal.muted));
                                        }
                                    });
                                });
                            });
                        });
                        ui.add_space(4.0);
                        // the bar: the copy, and the verification after it in green
                        let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), Sense::hover());
                        let split = st.verify && st.by_bytes && st.total_work > 0.0;
                        let copy = if split && p.status != Status::Done { p.done_bytes as f64 / st.total_work } else { st.pct };
                        widgets::pbar(ui, &pal, bar, copy as f32, bar_state(&p));
                        if split && st.verified > 0.0 && p.status != Status::Done {
                            let x0 = bar.left() + bar.width() * copy.min(1.0) as f32;
                            let w = bar.width() * (st.verified / st.total_work).min(1.0) as f32;
                            let r = Rect::from_min_size(Pos2::new(x0, bar.top()), Vec2::new(w, bar.height())).intersect(bar);
                            if r.width() >= 1.0 {
                                ui.painter().rect_filled(r, CornerRadius::same(5), pal.ok);
                            }
                        }
                        ui.add_space(3.0);
                        // `.xf-substate`: what holds it up on the left, the notes on the right
                        if !shown.sub_l.is_empty() || !shown.sub_r.is_empty() {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&shown.sub_l).font(widgets::tnum(11.0)).color(pal.muted));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(RichText::new(&shown.sub_r).font(widgets::tnum(11.0)).color(pal.muted));
                                });
                            });
                        }
                        let hide_chart = matches!(job.spec.op, crate::jobs::Op::Delete | crate::jobs::Op::Trash) && !st.by_bytes && p.samples.len() < 3
                        || finished && p.samples.len() < 3
                        // no room for it and the lists
                        || !finished && job.lists_files() && ctx.content_rect().height() < 780.0;
                        ui.add_space(6.0);
                        if !hide_chart {
                            if chart(ui, &mut self.job_view, &p, &st, !finished, &pal, axis_time) {
                                axis_time = !axis_time;
                            }
                            ui.add_space(6.0);
                        }
                        // the figures (`.xf-stats`): four to a row, small capitals over the value
                        let w = (ui.available_width() - 12.0) / 4.0;
                        for row in shown.cells.chunks(4) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                for (k, v, hl) in row {
                                    stat(ui, &pal, w, k, v, *hl);
                                }
                            });
                            ui.add_space(4.0);
                        }
                        if !finished {
                            ui.add_space(2.0);
                            // the open list shows the file already
                            let listed = self.job_view.files_open && job.files.lock().unwrap().rows.len() > 1;
                            phase_box(ui, &pal, &job, &p, if st.by_bytes { st.now } else { 0.0 }, listed, cancelling);
                        }
                        if p.conflict.is_none() && job.lists_files() && job.files.lock().unwrap().rows.len() > 1 {
                            ui.add_space(6.0);
                            let v = &mut self.job_view;
                            crate::xferlist::files(ui, &pal, &job, &mut v.files_open, &mut v.files_at, (room * 0.4).clamp(96.0, 192.0));
                        }
                        if let Some(c) = &p.conflict {
                            ui.add_space(8.0);
                            egui::Frame::NONE
                                .fill(pal.warn_soft())
                                .stroke(Stroke::new(1.0, pal.warn))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(egui::Margin::same(12))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.label(RichText::new(tr("This name exists already")).font(widgets::bold(14.0)).color(pal.warn));
                                    ui.add(egui::Label::new(RichText::new(c.dst.display().to_string()).font(widgets::bold(13.0)).color(pal.text)).wrap());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(trf("from {}", &[&c.src.parent().map(|p| p.display().to_string()).unwrap_or_default()]))
                                                .size(11.5)
                                                .color(pal.subtle),
                                        )
                                        .wrap(),
                                    );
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
                            egui::Frame::NONE
                                .stroke(Stroke::new(1.0, pal.crit_soft()))
                                .corner_radius(CornerRadius::same(9))
                                .inner_margin(egui::Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.set_min_height(24.0);
                                        ui.label(
                                            RichText::new(crate::app::plural(p.errors.len(), "error", "errors")).font(widgets::bold(13.0)).color(pal.crit),
                                        );
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if job.can_retry() && widgets::btn(ui, &pal, None, tr("Try again"), widgets::Btn::Primary, true, true).clicked() {
                                                again = true;
                                            }
                                            for (label, csv) in [("CSV", true), ("TXT", false)] {
                                                let r = widgets::btn(ui, &pal, None, label, widgets::Btn::Ghost, true, true);
                                                if r.on_hover_text(tr("Save the list of the errors in the downloads")).clicked() {
                                                    export = Some(csv);
                                                }
                                            }
                                            ui.label(RichText::new(tr("Export")).size(12.0).color(pal.muted));
                                        });
                                    });
                                    ui.add_space(4.0);
                                    // two lines each, only the ones in sight: there may be thousands
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    egui::ScrollArea::vertical().max_height(140.0).show_rows(ui, 35.0, p.errors.len(), |ui, range| {
                                        for (path, e) in &p.errors[range] {
                                            let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 35.0), egui::Sense::hover());
                                            let path = crate::vfs::display(path);
                                            let g = cut_line(ui, &path, FontId::monospace(12.0), pal.text, r.width(), 0.6);
                                            ui.painter().galley(r.min, g, pal.text);
                                            let g = cut_line(ui, e, FontId::proportional(12.0), pal.crit, r.width(), 0.0);
                                            ui.painter().galley(r.min + Vec2::new(0.0, 16.0), g, pal.crit);
                                            resp.on_hover_ui(|ui| {
                                                ui.label(path);
                                                ui.colored_label(pal.crit, e);
                                            });
                                        }
                                    });
                                });
                        }
                        // rynas's `need_password` summary: the shield, the archive wants its
                        // password, a field and Extract, which runs the job again with it
                        if finished && !p.locked.is_empty() {
                            ui.add_space(8.0);
                            egui::Frame::NONE
                                .fill(pal.crit_soft())
                                .stroke(Stroke::new(1.0, pal.crit))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(egui::Margin::same(12))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 10.0;
                                        let (g, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                                        widgets::glyph(ui.painter(), g.center(), 20.0, crate::dialogs::G_SHIELD, pal.crit);
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            ui.label(RichText::new(tr("The archive is protected by a password")).font(widgets::bold(13.5)).color(pal.text));
                                            let names: Vec<String> =
                                                p.locked.iter().map(|a| a.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(names.join(", ")).size(11.5).family(egui::FontFamily::Monospace).color(pal.muted),
                                                )
                                                .truncate(),
                                            );
                                            if p.wrong_password {
                                                ui.label(RichText::new(tr("Wrong password")).size(12.0).color(pal.crit));
                                            }
                                        });
                                    });
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        let id = egui::Id::unique(("job-pw", id));
                                        let edit = egui::TextEdit::singleline(&mut self.job_view.password)
                                            .id(id)
                                            .password(true)
                                            .hint_text(widgets::placeholder(&pal, tr("Password")));
                                        let r = widgets::input(ui, &pal, edit, ui.available_width() - 90.0);
                                        if !r.has_focus() && !r.lost_focus() && ui.memory(|m| m.focused().is_none()) {
                                            r.request_focus();
                                        }
                                        let go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                        let filled = !self.job_view.password.is_empty();
                                        if (widgets::btn(ui, &pal, None, tr("Extract"), widgets::Btn::Primary, filled, true).clicked() || go) && filled {
                                            retry = Some(std::mem::take(&mut self.job_view.password));
                                        }
                                    });
                                });
                        }
                    });
                    egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 6, bottom: 0 }).show(ui, |ui| {
                        let rate = st.eta.filter(|_| st.by_bytes).map(|e| (st.avg, e));
                        let mut open = !self.job_view.queue_closed;
                        queue_act = crate::xferlist::queue(ui, &pal, &self.jobs, &job, rate, &mut open, (room * 0.3).clamp(60.0, 150.0));
                        self.job_view.queue_closed = !open;
                        if finished {
                            return;
                        }
                        if self.job_view.ask_cancel {
                            ui.add_space(6.0);
                            let n = self.jobs.queue.waiting().iter().filter(|w| w.0 != id).count();
                            crate::xferlist::ask_box(ui, &pal, &trf("Other transfers are waiting: {}. Cancel them too?", &[&n]), |ui| {
                                if widgets::btn(ui, &pal, None, tr("Only this one"), widgets::Btn::Danger, true, true).clicked() {
                                    job.cancel();
                                    self.job_view.ask_cancel = false;
                                }
                                if widgets::btn(ui, &pal, None, tr("All"), widgets::Btn::Danger, true, true).clicked() {
                                    cancel_all = true;
                                    self.job_view.ask_cancel = false;
                                }
                                if widgets::btn(ui, &pal, None, tr("Do not cancel"), widgets::Btn::Normal, true, true).clicked() {
                                    self.job_view.ask_cancel = false;
                                }
                            });
                        }
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 18.0;
                            if job.lists_files() {
                                let mut quiet = job.unattended.load(Ordering::Relaxed);
                                if option(ui, &pal, &mut quiet, tr("Skip existing names without asking")) {
                                    job.set_unattended(quiet);
                                }
                            }
                            let mut c = self.job_view.close_at_end.unwrap_or(self.cfg.close_transfer_window);
                            if option(ui, &pal, &mut c, tr("Close when done")) {
                                self.job_view.close_at_end = Some(c);
                            }
                        });
                    });
                });
                // the foot (`.xf-foot`): the speed limit on the left, the actions on the right
                egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 8, bottom: 10 }).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        // as tall as the select and the buttons: the label sits on their middle
                        ui.set_min_height(34.0);
                        if !p.status.finished() {
                            ui.add_sized([0.0, 34.0], egui::Label::new(RichText::new(tr("Limit")).size(12.0).color(pal.muted)));
                            let mut cur = job.limit.load(Ordering::Relaxed);
                            let opts: Vec<(u64, &str)> = LIMITS.iter().map(|(v, l)| (*v, tr(l))).collect();
                            let w = widgets::select_width(ui, &opts, 130.0);
                            if widgets::select(ui, &pal, ("limit", id), &mut cur, &opts, w) {
                                job.limit.store(cur, Ordering::Relaxed);
                                self.limit = cur;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !p.status.finished() {
                                if widgets::btn(ui, &pal, Some("@stop"), tr("Cancel"), widgets::Btn::Danger, true, true).clicked() {
                                    if self.jobs.queue.waiting().iter().any(|w| w.0 != id) && p.status != Status::Queued {
                                        self.job_view.ask_cancel = true;
                                    } else {
                                        job.cancel();
                                    }
                                }
                                if p.status == Status::Queued {
                                    if widgets::btn(ui, &pal, Some("@play"), tr("Start now"), widgets::Btn::Normal, !self.jobs.queue.bound(id), true).clicked()
                                    {
                                        self.jobs.queue.start_now(id);
                                    }
                                } else if p.paused {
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
        // "Close when done": a copy that ended well and that the window watched running
        if !finished {
            self.job_view.saw_running = true;
        } else if self.job_view.saw_running
            && matches!(p.status, Status::Done)
            && p.errors.is_empty()
            && self.job_view.close_at_end.unwrap_or(self.cfg.close_transfer_window)
        {
            close = true;
        }
        if close {
            self.job_window = None;
            self.job_view.password.clear();
        }
        if let Some(pw) = retry
            && let Some(next) = self.jobs.retry_with_password(id, pw)
        {
            // the window follows the job run again
            self.job_window = Some(next.id);
        }
        if again && let Some(next) = self.jobs.retry_failed(id) {
            self.job_window = Some(next.id);
        }
        if let Some(csv) = export {
            match xfertext::export_errors(&p, csv) {
                Ok(f) => self.toast(trf("Saved in {}", &[&fsx::tilde(&f)]), false),
                Err(e) => self.toast(fsx::describe(&e), true),
            }
        }
        if cancel_all {
            self.jobs.cancel_all(id);
        }
        match queue_act {
            QueueAct::None => {}
            QueueAct::Open(j) => self.job_window = Some(j),
            QueueAct::Start(j) => self.jobs.queue.start_now(j),
            QueueAct::Move(j, to) => self.jobs.queue.move_to(j, to),
            QueueAct::Cancel(j) => {
                if let Some(j) = self.jobs.jobs.iter().find(|x| x.id == j) {
                    j.cancel();
                }
            }
        }
        if axis_time != self.cfg.xfer_axis_time {
            self.cfg.xfer_axis_time = axis_time;
            self.cfg.save();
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
        egui::Area::new(egui::Id::unique("transfers-drawer")).order(egui::Order::Foreground).anchor(Align2::RIGHT_TOP, Vec2::new(-10.0, 44.0)).show(
            ctx,
            |ui| {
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
                                if self.jobs.jobs.iter().any(|j| j.prog.lock().unwrap().status.finished())
                                    && widgets::btn(ui, &pal, None, tr("Clear finished"), widgets::Btn::Ghost, true, true).clicked()
                                {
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
            },
        );
        if close {
            self.drawer_open = false;
        }
    }
}

/// A check box as wide as its label, for a row of them; true when it changed.
fn option(ui: &mut egui::Ui, pal: &crate::theme::Palette, value: &mut bool, label: &str) -> bool {
    let w = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(14.0), pal.text).size().x + 25.0;
    ui.allocate_ui_with_layout(Vec2::new(w, 30.0), egui::Layout::top_down(egui::Align::Min), |ui| widgets::check(ui, pal, value, label).changed()).inner
}

/// The glyph of a transfer's operation.
fn op_glyph(op: &crate::jobs::Op) -> &'static str {
    use crate::jobs::Op;
    match op {
        Op::Copy => "@copy",
        Op::Move => "@move",
        Op::Trash | Op::Delete => "@trash",
        Op::Compress { .. } | Op::Extract { .. } | Op::ExtractMembers => "@archive",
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
    painter.text(rect.left_top() + Vec2::new(7.0, 18.0), Align2::LEFT_TOP, v, widgets::tnum_bold(12.5), if hl { pal.accent } else { pal.text });
}

/// One side of a name conflict (`.cmp > div`): its size and date, "newer" in green.
#[allow(clippy::too_many_arguments)]
fn cmp_card(ui: &mut egui::Ui, pal: &crate::theme::Palette, w: f32, title: &str, size: u64, mtime: i64, newer: bool) {
    egui::Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(w - 22.0);
            ui.vertical(|ui| {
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
                ui.label(RichText::new(fsx::human(size)).font(widgets::tnum(12.5)).color(pal.text));
                ui.label(RichText::new(fsx::iso_date(mtime)).font(widgets::tnum(12.5)).color(if newer { pal.ok } else { pal.text }));
            });
        });
}

/// The time of a job's newest sample (0 before the first): the texts of the window and of the
/// drawer's card change when it does, so the two always show the same numbers.
fn last_sample(p: &Progress) -> u64 {
    p.samples.last().map_or(0, |s| s[0])
}

/// While no sample comes (a stalled copy), the texts are worked out again this often (ms).
const TEXTS_AT_LEAST: f64 = 1000.0;

/// How often the chart moves while its head walks or its scale glides: 30 frames a second.
const GLIDE_FRAME: Duration = Duration::from_millis(33);

/// A transfer's card in the drawer (`.jcard`); true when clicked.
fn job_card(ui: &mut egui::Ui, pal: &crate::theme::Palette, j: &Job) -> bool {
    let p = j.snapshot();
    let st = xferchart::stats(&p, &j.spec.op, j.spec.verify);
    let finished = p.status.finished();
    // the texts under the bar change with each sample, like the window's
    let texts_id = egui::Id::unique(("jcard-texts", j.id));
    let texts_key = (std::mem::discriminant(&p.status), p.paused, j.cancel.load(Ordering::SeqCst), last_sample(&p));
    let wall = ui.ctx().input(|i| i.time) * 1000.0;
    let kept = ui.ctx().data(|d| d.get_temp::<(String, f64, String, String)>(texts_id));
    let key_text = format!("{texts_key:?}");
    // under the bar: the data and the speed while running, the state and the percentage
    // while held up, when and how long once over
    let (meta_l, meta_r) = if !finished {
        if xferchart::running(&p) {
            let done = if st.by_bytes {
                trf("{} of {}", &[&fsx::human(p.done_bytes), &fsx::human(p.total_bytes)])
            } else {
                trf("{} of {}", &[&fsx::human_count(p.done_files), &fsx::human_count(p.total_files)])
            };
            let mut right = Vec::new();
            if j.cancel.load(Ordering::SeqCst) {
                right.push(tr("Canceling…").to_owned());
            } else {
                if st.by_bytes {
                    right.push(speed(st.now));
                }
                if let Some(e) = st.eta {
                    right.push(duration(e));
                }
            }
            (done, right.join(" · "))
        } else {
            (chip_of(&p).0.to_owned(), format!("{}%", xferchart::pct_text(st.pct, false)))
        }
    } else {
        let at = p.finished.map(|f| clock_in(-(f.elapsed().as_secs_f64() * 1000.0)));
        let ended = [at.unwrap_or_default(), duration(p.active_ms())].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
        let why = match &p.status {
            Status::Failed(e) => e.clone(),
            Status::Cancelled => tr("Cancelled").into(),
            _ if !p.errors.is_empty() => trf("{} errors", &[&p.errors.len()]),
            _ => String::new(),
        };
        (ended, why)
    };
    let (meta_l, meta_r) = match kept {
        Some((k, at, l, r)) if k == key_text && wall - at < TEXTS_AT_LEAST => (l, r),
        _ => {
            ui.ctx().data_mut(|d| d.insert_temp(texts_id, (key_text, wall, meta_l.clone(), meta_r.clone())));
            (meta_l, meta_r)
        }
    };
    let id = ui.scope_id().with(("jcard", j.id));
    let hovered = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let out = egui::Frame::NONE
        .fill(pal.surface2)
        .stroke(Stroke::new(1.0, if hovered { pal.border_strong } else { pal.border }))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // `.jcard-top`: the tile, the title and route taking what is left, the chip, all
            // centred on one line 9 px apart
            let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
            let tile = Rect::from_center_size(Pos2::new(row.left() + 14.0, row.center().y), Vec2::splat(28.0));
            ui.put(tile, |ui: &mut egui::Ui| {
                widgets::icon_tile(ui, pal, op_glyph(&j.spec.op), widgets::Tone::Accent, 28.0);
                ui.response()
            });
            let (t, tone) = chip_of(&p);
            let chip_w = widgets::caps(ui, t, 10.5, 0.04, pal.text, true).size().x + 14.0;
            let chip_r = Rect::from_min_size(Pos2::new(row.right() - chip_w, row.center().y - 8.5), Vec2::new(chip_w, 17.0));
            ui.put(chip_r, |ui: &mut egui::Ui| widgets::chip(ui, pal, t, tone));
            let (x0, x1) = (tile.right() + 9.0, chip_r.left() - 9.0);
            let line = |s: &str, font: FontId, color: Color32| {
                let mut lj = egui::text::LayoutJob::single_section(s.to_owned(), egui::TextFormat { font_id: font, color, ..Default::default() });
                lj.wrap = egui::text::TextWrapping::truncate_at_width((x1 - x0).max(10.0));
                ui.painter().layout_job(lj)
            };
            let title = line(&j.title, widgets::bold(13.3), pal.text);
            let sub = line(&route(j), FontId::proportional(12.0), pal.subtle);
            let top = row.center().y - (title.size().y + 2.0 + sub.size().y) / 2.0;
            let sub_y = top + title.size().y + 2.0;
            ui.painter().galley(Pos2::new(x0, top), title, pal.text);
            ui.painter().galley(Pos2::new(x0, sub_y), sub, pal.subtle);
            ui.add_space(8.0);
            let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 5.0), Sense::hover());
            widgets::pbar(ui, pal, bar, st.pct as f32, bar_state(&p));
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(meta_l).font(widgets::tnum(11.5)).color(pal.muted));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(meta_r).font(widgets::tnum(11.5)).color(pal.muted)).truncate());
                });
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

/// A line of text in `font`, its middle cut out when wider than `max` (see
/// [`xfertext::cut_middle`]).
pub fn cut_line(ui: &egui::Ui, text: &str, font: FontId, color: Color32, max: f32, tail: f32) -> Arc<egui::Galley> {
    let lay = |s: &str| ui.painter().layout_no_wrap(s.to_owned(), font.clone(), color);
    lay(&xfertext::cut_middle(text, tail, |s| lay(s).size().x <= max))
}

/// The window's head: the operation's tile, what it does with its state chip beside it, the
/// name of the item (or items) under it, the close button on the right; then a line for where
/// it comes from and one for where it goes. True when the close button was clicked.
fn head(ui: &mut egui::Ui, pal: &crate::theme::Palette, job: &Job, p: &Progress) -> bool {
    let w = ui.available_width();
    let (row, _) = ui.allocate_exact_size(Vec2::new(w, 38.0), Sense::hover());
    let tile = Rect::from_center_size(Pos2::new(row.left() + 14.0, row.center().y), Vec2::splat(28.0));
    let close_r = Rect::from_center_size(Pos2::new(row.right() - 14.0, row.center().y), Vec2::splat(28.0));
    ui.put(tile, |ui: &mut egui::Ui| {
        widgets::icon_tile(ui, pal, op_glyph(&job.spec.op), widgets::Tone::Accent, 28.0);
        ui.response()
    });
    let close = ui.put(close_r, |ui: &mut egui::Ui| widgets::icon_btn_sized(ui, pal, crate::ui::G_CLOSE, tr("Close"), true, false, 28.0)).clicked();
    // the text between the tile and the close button, 9 px from each
    let (x0, x1) = (tile.right() + 9.0, close_r.left() - 9.0);
    let (text, tone) = chip_of(p);
    let chip = widgets::caps(ui, text, 10.5, 0.04, chip_colors(pal, tone).1, true);
    let chip_w = chip.size().x + 14.0;
    let title = cut_line(ui, &xfertext::title(&job.spec), widgets::bold(14.0), pal.text, x1 - x0 - chip_w - 8.0, 0.0);
    // one name keeps its extension; of several, the first ones show
    let names = xfertext::names(&job.spec);
    let one = job.spec.sources.len() == 1;
    let name = cut_line(ui, &names, FontId::proportional(13.0), pal.muted, x1 - x0, if one { 0.4 } else { 0.0 });
    let name_r = Rect::from_min_size(Pos2::new(x0, row.top() + 20.0), name.size());
    let painter = ui.painter();
    let ty = row.top() + title.size().y / 2.0;
    let cr = Rect::from_min_size(Pos2::new(x0 + title.size().x + 8.0, ty - 8.5), Vec2::new(chip_w, 17.0));
    painter.galley(Pos2::new(x0, row.top()), title, pal.text);
    painter.rect_filled(cr, CornerRadius::same(9), chip_colors(pal, tone).0);
    painter.galley(cr.center() - chip.size() / 2.0, chip, chip_colors(pal, tone).1);
    painter.galley(name_r.min, name, pal.muted);
    ui.interact(name_r, ui.scope_id().with("xf-name"), Sense::hover()).on_hover_text(names);

    // the two ends, their labels in a column of their own
    let ends: Vec<_> = [(xfertext::from_label(), xfertext::from(&job.spec)), (xfertext::to_label(), xfertext::to(&job.spec))]
        .into_iter()
        .filter_map(|(l, e)| Some((widgets::caps(ui, l, 10.0, 0.05, pal.subtle, true), e?)))
        .collect();
    let label_w = ends.iter().map(|(l, _)| l.size().x).fold(0.0, f32::max);
    ui.add_space(8.0);
    for (label, end) in ends {
        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::hover());
        let y = r.center().y;
        let painter = ui.painter();
        painter.galley(Pos2::new(r.left(), y - label.size().y / 2.0), label, pal.subtle);
        let mut x = r.left() + label_w + 10.0;
        if let Some(server) = &end.server {
            let g = cut_line(ui, server, widgets::bold(12.5), pal.text, w * 0.45, 0.3);
            let gw = g.size().x;
            painter.galley(Pos2::new(x, y - g.size().y / 2.0), g, pal.text);
            x += gw + 8.0;
        }
        // of a path the last folders matter most
        let g = cut_line(ui, &end.path, FontId::monospace(12.0), pal.muted, r.right() - x, 0.7);
        painter.galley(Pos2::new(x, y - g.size().y / 2.0), g, pal.muted);
        resp.on_hover_text(end.full);
    }
    close
}

/// What the job is doing right now and what comes after, the item it is at when there are
/// several, and what slows it down or may stop it.
fn phase_box(ui: &mut egui::Ui, pal: &crate::theme::Palette, job: &Job, p: &Progress, now_speed: f64, listed: bool, cancelling: bool) {
    egui::Frame::NONE
        .fill(pal.surface2)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(9, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            let (now, next) = xfertext::phase(p, &job.spec, cancelling);
            ui.add(egui::Label::new(RichText::new(now).font(widgets::bold(13.0)).color(pal.text)).wrap());
            if !next.is_empty() {
                ui.add(egui::Label::new(RichText::new(next).size(12.0).color(pal.muted)).wrap());
            }
            let counts = job.files.lock().unwrap().counts().unwrap_or((p.done_files, p.total_files));
            if !listed && counts.1 > 1 && !p.current.is_empty() && !matches!(p.status, Status::Queued | Status::Scanning) {
                ui.add_space(4.0);
                let at = (counts.0 + 1).min(counts.1);
                let count = trf("Item {} of {}", &[&fsx::human_count(at), &fsx::human_count(counts.1)]);
                let pct = if p.cur_size > 0 { format!("{}%", (p.cur_done.min(p.cur_size) as f64 / p.cur_size as f64 * 100.0) as u32) } else { String::new() };
                let w = ui.available_width();
                let count = ui.painter().layout_no_wrap(count, widgets::tnum(12.0), pal.muted);
                let pct = ui.painter().layout_no_wrap(pct, widgets::tnum(12.0), pal.muted);
                let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 17.0), Sense::hover());
                let x = r.left() + count.size().x + 10.0;
                let name = cut_line(ui, &p.current, FontId::proportional(12.5), pal.text, r.right() - x - pct.size().x - 10.0, 0.4);
                let mid = |g: &egui::Galley| r.center().y - g.size().y / 2.0;
                let painter = ui.painter();
                painter.galley(Pos2::new(r.right() - pct.size().x, mid(&pct)), pct.clone(), pal.muted);
                painter.galley(Pos2::new(r.left(), mid(&count)), count.clone(), pal.muted);
                painter.galley(Pos2::new(x, mid(&name)), name.clone(), pal.text);
                resp.on_hover_text(&p.current);
                if p.cur_size > 0 {
                    ui.add_space(2.0);
                    let (bar, _) = ui.allocate_exact_size(Vec2::new(w, 5.0), Sense::hover());
                    widgets::pbar(ui, pal, bar, p.cur_done as f32 / p.cur_size.max(1) as f32, bar_state(p));
                }
            }
            for (text, warn) in xfertext::notices(p, job.limit.load(Ordering::Relaxed), now_speed) {
                ui.add_space(3.0);
                ui.add(egui::Label::new(RichText::new(text).size(12.0).color(if warn { pal.warn } else { pal.muted })).wrap());
            }
        });
}

/// A chip's background and text colours.
fn chip_colors(pal: &crate::theme::Palette, tone: widgets::ChipTone) -> (Color32, Color32) {
    use widgets::ChipTone::*;
    match tone {
        Accent => (pal.accent_soft(), pal.accent),
        Warn => (pal.warn_soft(), pal.warn),
        Ok => (pal.ok_soft(), pal.ok),
        Crit => (pal.crit_soft(), pal.crit),
    }
}

/// `color` at opacity `a`.
fn alpha(c: Color32, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// The speed chart (`.xf-chart`, rynas's `draw`): throughput against progress (or time), with
/// the average. True when the axis toggle was clicked.
#[allow(clippy::too_many_arguments)]
fn chart(ui: &mut egui::Ui, view: &mut JobView, p: &Progress, st: &Stats, active: bool, pal: &crate::theme::Palette, axis_time: bool) -> bool {
    // 104 px on the page's background, a border, 8 px corners
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 104.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect(rect, CornerRadius::same(8), pal.bg, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    let faint = pal.subtle;
    let wall = ui.input(|i| i.time) * 1000.0;
    let toggled = legend(ui, &painter, rect, pal, axis_time);

    let work = xferchart::work_of(st.by_bytes);
    let s = &p.samples;
    let (pl, pr, pt, pb) = (8.0f32, 64.0f32, 22.0f32, 10.0f32);
    let (wpx, hh) = (rect.width() - pl - pr, rect.height() - pt - pb);
    let progress_axis = !axis_time;
    let t_end = s.last().map(|x| x[0]).unwrap_or(0) as f64;

    // the speed at each sample: the work done over the ~2 s before it, from the cumulative
    // counters, so bursts average out instead of drawing spikes
    let span = if progress_axis { t_end.max(1.0) } else { 30000f64.max(st.elapsed).max(t_end) };
    let win = xferchart::window(span, wpx as f64);
    // read once per sample, not once per frame
    let key = (s.len(), t_end as u64, win.to_bits(), st.by_bytes);
    if view.curve_key != key {
        view.curve_key = key;
        view.curve = xferchart::speed_curve(s, work, win, xferchart::done_of(st.by_bytes), xferchart::free_of(st.by_bytes));
    }
    let pts = std::mem::take(&mut view.curve);
    let period = xferchart::sample_period(s);
    let head_t = if pts.is_empty() { 0.0 } else { view.head_time(active, &pts, period, wall) };
    let xmax = if progress_axis {
        st.total_work.max(1.0)
    } else if active {
        30000f64.max(head_t)
    } else {
        span
    };
    let x_of = |t: f64, w: f64| rect.left() + pl + ((if progress_axis { w.min(xmax) } else { t }) / xmax) as f32 * wpx;
    // one point per ~2 px on the progress axis (a slow stretch packs many points together)
    struct P {
        x: f32,
        v: f64,
        verifying: bool,
        free: bool,
        n: u32,
    }
    let mut plot: Vec<P> = Vec::new();
    for q in &pts {
        let x = x_of(q.t, q.w);
        match plot.last_mut() {
            Some(last) if progress_axis && x - last.x < 2.0 => {
                last.n += 1;
                last.v += (q.v - last.v) / last.n as f64;
                last.verifying |= q.verifying;
                last.free |= q.free;
            }
            _ => plot.push(P { x, v: q.v, verifying: q.verifying, free: q.free, n: 1 }),
        }
    }
    // a job that starts by skipping: the line starts where the data starts to move
    let mut lead = 0;
    while lead + 2 < plot.len() && plot[lead + 1].free {
        lead += 1;
    }
    plot.drain(..lead);

    // the scale: a round top over the smoothed peak and the average, with hysteresis (it
    // grows at once, shrinks only once everything fits in half of it)
    let peak_v = plot.iter().fold(0.0f64, |a, q| a.max(q.v));
    let want = (peak_v * 1.1).max(st.avg * 1.3).max(1.0);
    let renew = match view.y_top {
        None => true,
        Some(((top, _), ax, bytes)) => want > top || want < top * 0.5 || ax != axis_time || bytes != st.by_bytes,
    };
    if renew {
        view.y_top = Some((xferchart::round_top(want, st.by_bytes), axis_time, st.by_bytes));
    }
    let (top, tick) = view.y_top.map(|t| t.0).unwrap_or((1.0, 1.0));
    let ymax = view.shown_top(top, wall);
    let base = rect.top() + pt + hh;
    let y_of = |v: f64| base - ((v.clamp(0.0, ymax) / ymax) as f32) * hh;

    if plot.len() < 2 {
        let text = if active { tr("waiting for the first data…") } else { tr("no data") };
        painter.text(rect.center() + Vec2::new(0.0, 6.0), Align2::CENTER_CENTER, text, FontId::proportional(12.0), faint);
        view.curve = pts;
        return toggled;
    }
    // grid and round tick labels
    let grid = if pal.dark { Color32::from_rgba_unmultiplied(228, 231, 236, 20) } else { Color32::from_rgba_unmultiplied(52, 59, 88, 31) };
    let mut k = 0;
    while k as f64 * tick <= ymax * (1.0 + 1e-9) {
        let y = y_of(k as f64 * tick).round() + 0.5;
        let (a, b) = (Pos2::new(rect.left() + pl, y), Pos2::new(rect.left() + pl + wpx, y));
        if k == 0 {
            painter.line_segment([a, b], Stroke::new(1.0, pal.border));
        } else {
            painter.add(Shape::dashed_line(&[a, b], Stroke::new(1.0, grid), 2.0, 4.0));
            let label = if st.by_bytes { xferchart::tick_speed(k as f64 * tick) } else { xferchart::tick_count(k as f64 * tick) };
            painter.text(Pos2::new(b.x + 6.0, y_of(k as f64 * tick)), Align2::LEFT_CENTER, label, FontId::proportional(10.5), faint);
        }
        k += 1;
        if k > 50 {
            break;
        }
    }
    // where the line has got to, between the two points around that moment
    let mut hi = pts.len() - 1;
    while hi > 1 && pts[hi - 1].t > head_t {
        hi -= 1;
    }
    let (pa, pb) = (pts[hi - 1], pts[hi]);
    let f = if pb.t > pa.t { ((head_t - pa.t) / (pb.t - pa.t)).clamp(0.0, 1.0) } else { 1.0 };
    let head_x = x_of(pa.t + (pb.t - pa.t) * f, pa.w + (pb.w - pa.w) * f);
    let inner_top = rect.top() + pt;
    if progress_axis {
        // the progress so far, faintly
        let right = if active { head_x } else { rect.left() + pl + (st.done_work / xmax) as f32 * wpx };
        let r = Rect::from_min_max(Pos2::new(rect.left() + pl, inner_top), Pos2::new(right.max(rect.left() + pl), base));
        painter.rect_filled(r, CornerRadius::ZERO, alpha(pal.accent, 0.16 * 0.45));
    } else {
        painter.text(Pos2::new(rect.left() + pl, rect.bottom() - 2.0), Align2::LEFT_BOTTOM, xferchart::fmt_time(0.0), FontId::proportional(10.5), faint);
        painter.text(
            Pos2::new(rect.left() + pl + wpx, rect.bottom() - 2.0),
            Align2::RIGHT_BOTTOM,
            xferchart::fmt_time(xmax),
            FontId::proportional(10.5),
            faint,
        );
        // pauses (holes in the samples), shaded
        for (a, b) in xferchart::pauses(s) {
            if a < head_t {
                let (xa, xb) = (x_of(a, 0.0), x_of(b.min(head_t), 0.0));
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(xa, inner_top), Pos2::new(xa + (xb - xa).max(1.0), base)),
                    CornerRadius::ZERO,
                    alpha(faint, 0.12),
                );
            }
        }
    }
    // the curve: monotone cubic through the points, so it never dips below 0 nor overshoots
    // a peak; filled down to the baseline
    let xy: Vec<(f32, f32)> = plot.iter().map(|q| (q.x, y_of(q.v))).collect();
    let m = xferchart::monotone_tangents(&xy);
    // the points of piece k every ~1.5 px (x is linear along it), its start left out
    let piece = |k: usize, out: &mut Vec<Pos2>| {
        let ((x0, y0), (x1, y1)) = (xy[k], xy[k + 1]);
        let dx = x1 - x0;
        let n = ((dx / 1.5).ceil() as usize).clamp(1, 400);
        for i in 1..=n {
            let u = i as f32 / n as f32;
            out.push(Pos2::new(x0 + dx * u, xferchart::piece_y(y0, y1, m[k], m[k + 1], dx, u)));
        }
    };
    // the height of the curve at `px`: the same cubic the pieces draw
    let curve_y = |px: f32| {
        let mut k = xy.len() - 2;
        while k > 0 && xy[k].0 > px {
            k -= 1;
        }
        let ((x0, y0), (x1, y1)) = (xy[k], xy[k + 1]);
        let d = x1 - x0;
        if d <= 0.0 {
            return y1;
        }
        xferchart::piece_y(y0, y1, m[k], m[k + 1], d, ((px - x0) / d).clamp(0.0, 1.0))
    };
    let accent = pal.accent;
    // what is past the head is drawn already, and shows as the head gets there
    let clipped = painter.with_clip_rect(Rect::from_min_max(rect.min, Pos2::new(head_x + 1.0, rect.bottom())).intersect(rect));
    // filled under the stretches where data moved (a vertical gradient of the accent, 0.38
    // at the top to 0.03 at the baseline); a stretch done without moving data is a dashed
    // line with nothing under it
    let shade = |y: f32| alpha(accent, 0.38 + (0.03 - 0.38) * ((y - inner_top) / hh).clamp(0.0, 1.0));
    let n = xy.len();
    let mut a = 0;
    while a < n - 1 {
        if plot[a + 1].free {
            a += 1;
            continue;
        }
        let mut b = a;
        while b < n - 1 && !plot[b + 1].free {
            b += 1;
        }
        let mut line = vec![Pos2::new(xy[a].0, xy[a].1)];
        for k in a..b {
            piece(k, &mut line);
        }
        let mut mesh = egui::Mesh::default();
        for (i, q) in line.iter().enumerate() {
            mesh.colored_vertex(*q, shade(q.y));
            mesh.colored_vertex(Pos2::new(q.x, base), shade(base));
            if i > 0 {
                let j = (i as u32) * 2;
                mesh.add_triangle(j - 2, j - 1, j);
                mesh.add_triangle(j - 1, j + 1, j);
            }
        }
        clipped.add(Shape::mesh(mesh));
        a = b;
    }
    // the line, green where the data is being verified (one path per run of one colour)
    let mut a = 0;
    while a < n - 1 {
        let (ver, free) = (plot[a + 1].verifying, plot[a + 1].free);
        let mut b = a;
        while b < n - 1 && plot[b + 1].verifying == ver && plot[b + 1].free == free {
            b += 1;
        }
        let color = if ver { pal.ok } else { accent };
        if free {
            let line: Vec<Pos2> = (a..=b).map(|k| Pos2::new(xy[k].0, xy[k].1)).collect();
            clipped.add(Shape::dashed_line(&line, Stroke::new(2.0, color), 4.0, 4.0));
        } else {
            let mut line = vec![Pos2::new(xy[a].0, xy[a].1)];
            for k in a..b {
                piece(k, &mut line);
            }
            clipped.add(Shape::line(line, Stroke::new(2.0, color)));
        }
        a = b;
    }
    // the head of the line, on the curve: the dot and its halo
    let gliding = view.head.is_some_and(|h| head_t < h.target);
    if active || gliding {
        let x = head_x.min(xy[n - 1].0);
        let c = Pos2::new(x, curve_y(x));
        painter.circle_filled(c, 6.5, alpha(accent, 0.35));
        painter.circle_filled(c, 3.5, accent);
    }
    // the average
    if st.avg > 0.0 {
        let y = y_of(st.avg).round() + 0.5;
        painter.add(Shape::dashed_line(&[Pos2::new(rect.left() + pl, y), Pos2::new(rect.left() + pl + wpx, y)], Stroke::new(1.0, pal.muted), 5.0, 4.0));
    }
    // hover: the moment under the pointer, its speed and how far along it was
    if let Some(hp) = resp.hover_pos() {
        let mut best = pts[0];
        for q in &pts {
            if q.t <= head_t && (x_of(q.t, q.w) - hp.x).abs() < (x_of(best.t, best.w) - hp.x).abs() {
                best = *q;
            }
        }
        let x = x_of(best.t, best.w);
        painter.line_segment([Pos2::new(x, inner_top), Pos2::new(x, base)], Stroke::new(1.0, pal.border_strong));
        painter.circle_filled(Pos2::new(x, y_of(best.v)), 3.0, pal.text);
        let pct = if st.total_work > 0.0 { (best.w / st.total_work * 100.0).round() } else { 0.0 };
        let v = if st.by_bytes { speed(best.v) } else { trf("{}/s", &[&xferchart::per_second(best.v)]) };
        let text = format!("{} · {} · {}%", xferchart::fmt_time(best.t), v, pct);
        let g = painter.layout_no_wrap(text, widgets::tnum(11.5), pal.text);
        let tw = g.size().x + 16.0;
        let left = (x - tw / 2.0).clamp(rect.left() + 4.0, rect.right() - tw - 4.0);
        let tip = Rect::from_min_size(Pos2::new(left, rect.top() + 4.0), Vec2::new(tw, g.size().y + 8.0));
        painter.rect(tip, CornerRadius::same(6), pal.surface3, Stroke::new(1.0, pal.border_strong), egui::StrokeKind::Inside);
        painter.galley(tip.min + Vec2::new(8.0, 4.0), g, pal.text);
    }
    // the head walking to the newest sample, the scale gliding: drawn again soon, at 30 frames
    // a second (smooth enough for a chart; at the screen's rate, 144 Hz, the whole window was
    // drawn again 144 times a second, half a core for the duration of a copy)
    if gliding || view.y_moving {
        ui.ctx().request_repaint_after(GLIDE_FRAME);
    }
    view.curve = pts;
    toggled
}

/// The chart's legend (`.legend`, top left): the speed and the average, and the axis toggle
/// (dotted underline). True when the toggle was clicked.
fn legend(ui: &mut egui::Ui, painter: &egui::Painter, rect: Rect, pal: &crate::theme::Palette, axis_time: bool) -> bool {
    let font = FontId::proportional(10.0);
    let mut x = rect.left() + 8.0;
    let y = rect.top() + 3.0 + 6.5;
    for (color, text) in [(pal.accent, tr("speed")), (pal.muted, tr("average"))] {
        painter.rect_filled(Rect::from_min_size(Pos2::new(x, y - 1.5), Vec2::new(10.0, 3.0)), CornerRadius::same(2), color);
        x += 15.0;
        let r = painter.text(Pos2::new(x, y), Align2::LEFT_CENTER, text, font.clone(), pal.subtle);
        x = r.right() + 10.0;
    }
    let label = if axis_time { tr("axis: time") } else { tr("axis: progress") };
    let g = painter.layout_no_wrap(label.to_owned(), font, pal.subtle);
    let r = Rect::from_min_size(Pos2::new(x, y - g.size().y / 2.0), g.size());
    let resp = ui.interact(r.expand(2.0), ui.scope_id().with("axis-toggle"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = if resp.hovered() { pal.muted } else { pal.subtle };
    painter.galley(r.min, g, color);
    painter.add(Shape::dashed_line(&[Pos2::new(r.left(), r.bottom()), Pos2::new(r.right(), r.bottom())], Stroke::new(1.0, color), 1.0, 1.5));
    resp.clicked()
}
