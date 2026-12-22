//! The two lists of the transfer window: the files of the job, one by one, and the jobs
//! that wait for their turn.

use crate::egui::{self, Align2, CornerRadius, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use crate::fsx;
use crate::i18n::{tr, trf};
use crate::joblist::FileState;
use crate::jobs::{Job, Manager};
use crate::theme::Palette;
use crate::transfers::cut_line;
use crate::widgets;
use crate::xfertext;
use std::sync::Arc;

const HEAD_H: f32 = 30.0;
const FILE_H: f32 = 24.0;
const JOB_H: f32 = 30.0;

/// A section of the window: its head (an arrow, the title, a summary on the right), open or
/// closed, and its content. The box is the one of the phase.
fn section(ui: &mut egui::Ui, pal: &Palette, title: &str, sum: &str, open: &mut bool, body: impl FnOnce(&mut egui::Ui)) {
    let frame = egui::Frame::NONE.fill(pal.surface2).stroke(Stroke::new(1.0, pal.border)).corner_radius(CornerRadius::same(7));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), HEAD_H), Sense::click());
        let y = r.center().y;
        let color = if resp.hovered() { pal.text } else { pal.muted };
        let turn = if *open { std::f32::consts::FRAC_PI_2 } else { 0.0 };
        crate::lineicons::paint_turned(ui.painter(), Pos2::new(r.left() + 15.0, y), 13.0, "chev", color, turn);
        ui.painter().text(Pos2::new(r.left() + 27.0, y), Align2::LEFT_CENTER, title, widgets::bold(13.0), pal.text);
        ui.painter().text(Pos2::new(r.right() - 9.0, y), Align2::RIGHT_CENTER, sum, widgets::tnum(12.0), pal.muted);
        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            *open = !*open;
        }
        if *open {
            ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0, pal.border));
            body(ui);
        }
    });
}

/// The height of a list of `n` rows, never one cut in two at the end.
fn whole_rows(n: usize, row: f32, max_h: f32) -> f32 {
    (n as f32).min((max_h / row).floor().max(2.0)) * row
}

/// The small button at the end of a row, seen when `show`; true when clicked.
fn row_button(ui: &egui::Ui, pal: &Palette, id: egui::Id, at: Rect, glyph: &str, tip: &str, show: bool) -> bool {
    let r = ui.interact(at, id, Sense::click());
    if r.hovered() {
        ui.painter().rect_filled(at, CornerRadius::same(5), pal.surface3);
    }
    if show || r.hovered() {
        widgets::glyph(ui.painter(), at.center(), 13.0, glyph, if r.hovered() { pal.text } else { pal.muted });
    }
    r.on_hover_text(tip).clicked()
}

/// The files of a job, in the order they are done; the ones to come can be taken out.
pub fn files(ui: &mut egui::Ui, pal: &Palette, job: &Job, open: &mut bool, seen: &mut Option<usize>, max_h: f32) {
    let mut f = job.files.lock().unwrap();
    let total = f.rows.len() as u64 + f.more;
    if total < 2 {
        return;
    }
    let (done, skipped, failed) = f.tally();
    let mut sum = vec![trf("{} of {} done", &[&fsx::human_count(done), &fsx::human_count(total)])];
    if skipped > 0 {
        sum.push(trf("{} skipped", &[&fsx::human_count(skipped)]));
    }
    if failed > 0 {
        sum.push(trf("{} failed", &[&fsx::human_count(failed)]));
    }
    let (cur_done, cur_size) = {
        let p = job.prog.lock().unwrap();
        (p.cur_done, p.cur_size)
    };
    let live = !job.prog.lock().unwrap().status.finished();
    let base = common_base(job);
    let id = ui.scope_id().with("xf-files");
    let mut toggled = None;
    section(ui, pal, tr("Files"), &sum.join(" · "), open, |ui| {
        let current = f.current;
        let rows = f.rows.len() + usize::from(f.more > 0);
        let h = whole_rows(rows, FILE_H, max_h);
        let mut area = egui::ScrollArea::vertical().id_salt("xf-files").max_height(h).min_scrolled_height(h).auto_shrink([false, true]);
        // it follows the file being copied, one row of what is done left above it
        if live && *seen != current {
            *seen = current;
            area = area.vertical_scroll_offset(current.unwrap_or(0).saturating_sub(1) as f32 * FILE_H);
        }
        area.show_rows(ui, FILE_H, rows, |ui, range| {
            for i in range {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), FILE_H), Sense::hover());
                let Some(row) = f.rows.get(i) else {
                    let text = trf("and {} more", &[&fsx::human_count(f.more)]);
                    ui.painter().text(Pos2::new(r.left() + 27.0, r.center().y), Align2::LEFT_CENTER, text, FontId::proportional(12.0), pal.subtle);
                    continue;
                };
                let out = row.state == FileState::Waiting && f.skips(&row.path);
                let hot = ui.rect_contains_pointer(r);
                if hot {
                    ui.painter().rect_filled(r, CornerRadius::ZERO, pal.surface3.gamma_multiply(0.5));
                }
                let (note, color) = match row.state {
                    _ if out => (tr("to skip").to_owned(), pal.muted),
                    FileState::Waiting => (fsx::human(row.size), pal.subtle),
                    FileState::Running if cur_size > 0 => (format!("{}%", (cur_done.min(cur_size) as f64 / cur_size as f64 * 100.0) as u32), pal.accent),
                    FileState::Running => (String::new(), pal.accent),
                    FileState::Done => (fsx::human(row.size), pal.muted),
                    FileState::Skipped => (tr("skipped").to_owned(), pal.muted),
                    FileState::Exists => (tr("already there").to_owned(), pal.warn),
                    FileState::Failed => (tr("failed").to_owned(), pal.crit),
                };
                let y = r.center().y;
                state_mark(ui, pal, Pos2::new(r.left() + 15.0, y), row.state, out);
                let can = live && row.state == FileState::Waiting;
                let right = r.right() - 9.0 - if live { 22.0 } else { 0.0 };
                let note = ui.painter().layout_no_wrap(note, widgets::tnum(12.0), color);
                let nx = right - note.size().x;
                let ny = y - note.size().y / 2.0;
                let name = row.path.strip_prefix(&base).unwrap_or(&row.path).to_string_lossy();
                let name_c = match row.state {
                    FileState::Running => pal.text,
                    FileState::Failed => pal.crit,
                    _ if out => pal.subtle,
                    _ => pal.muted,
                };
                let g = cut_line(ui, &name, FontId::proportional(12.5), name_c, nx - r.left() - 27.0 - 10.0, 0.5);
                let gr = Rect::from_min_size(Pos2::new(r.left() + 27.0, y - g.size().y / 2.0), g.size());
                ui.painter().galley(gr.min, g, name_c);
                if out {
                    ui.painter().hline(gr.x_range(), y, Stroke::new(1.0, pal.subtle));
                }
                ui.painter().galley(Pos2::new(nx, ny), note, color);
                if can {
                    let at = Rect::from_center_size(Pos2::new(r.right() - 17.0, y), Vec2::splat(20.0));
                    let (glyph, tip) = if out { ("@undo", tr("Copy it after all")) } else { ("@close", tr("Skip this file")) };
                    if row_button(ui, pal, id.with(i), at, glyph, tip, hot || out) {
                        toggled = Some(i);
                    }
                }
                resp.on_hover_ui(|ui| {
                    ui.label(crate::vfs::display(&row.path));
                    if let Some(e) = &row.error {
                        ui.colored_label(pal.crit, e);
                    }
                });
            }
        });
    });
    if let Some(i) = toggled {
        f.toggle(i);
    }
}

/// The folder the names of the list are told from.
fn common_base(job: &Job) -> std::path::PathBuf {
    if let crate::jobs::Op::Sync { base, .. } = &job.spec.op {
        return base.clone();
    }
    // one folder: its name is in the head already
    if let [one] = job.spec.sources.as_slice() {
        return one.clone();
    }
    let mut it = job.spec.sources.iter().filter_map(|s| s.parent());
    let mut base = it.next().map(|p| p.to_path_buf()).unwrap_or_default();
    for p in it {
        while !p.starts_with(&base) && base.pop() {}
    }
    base
}

fn state_mark(ui: &egui::Ui, pal: &Palette, c: Pos2, s: FileState, out: bool) {
    let p = ui.painter();
    match s {
        FileState::Done => widgets::glyph(p, c, 13.0, "@check", pal.ok),
        FileState::Failed => widgets::glyph(p, c, 13.0, "@alert", pal.crit),
        FileState::Running => {
            p.circle_filled(c, 3.5, pal.accent);
        }
        FileState::Waiting if !out => {
            p.circle_stroke(c, 3.0, Stroke::new(1.2, pal.subtle));
        }
        _ => {
            p.hline(c.x - 4.0..=c.x + 4.0, c.y, Stroke::new(1.5, if s == FileState::Exists { pal.warn } else { pal.subtle }));
        }
    }
}

pub enum QueueAct {
    None,
    Open(u64),
    Start(u64),
    Cancel(u64),
    Move(u64, usize),
}

/// The jobs that wait, in their order: dragged to another place, started at once, taken out.
/// `rate`: the speed and the time left of the job of the window, for the time they all take.
pub fn queue(ui: &mut egui::Ui, pal: &Palette, jobs: &Manager, this: &Job, rate: Option<(f64, f64)>, open: &mut bool, max_h: f32) -> QueueAct {
    let waiting: Vec<(Arc<Job>, Option<u64>)> = jobs
        .queue
        .waiting()
        .into_iter()
        .filter_map(|(id, by)| Some((jobs.jobs.iter().find(|j| j.id == id)?.clone(), by)))
        .filter(|(_, by)| by.is_some())
        .collect();
    let mut act = QueueAct::None;
    if waiting.is_empty() {
        return act;
    }
    let sizes: Vec<u64> = waiting.iter().map(|(j, _)| j.prog.lock().unwrap().total_bytes).collect();
    let mut sum = fsx::human_count(waiting.len() as u64);
    // only when all of them wait for this one, and all sizes are known
    let mut chain = vec![this.id];
    for (j, by) in &waiting {
        if by.is_some_and(|b| chain.contains(&b)) {
            chain.push(j.id);
        }
    }
    if let Some((speed, eta)) = rate.filter(|r| r.0 > 0.0 && chain.len() == waiting.len() + 1 && sizes.iter().all(|s| *s > 0)) {
        let ms = eta + sizes.iter().sum::<u64>() as f64 / speed * 1000.0;
        sum = format!("{sum} · {}", trf("all done in about {}", &[&xfertext::rough(ms)]));
    }
    let id = ui.scope_id().with("xf-queue");
    let drag_id = id.with("drag");
    section(ui, pal, tr("In the queue"), &sum, open, |ui| {
        let h = whole_rows(waiting.len(), JOB_H, max_h);
        egui::ScrollArea::vertical().id_salt("xf-queue").max_height(h).min_scrolled_height(h).auto_shrink([false, true]).show(ui, |ui| {
            let dragged = ui.ctx().data(|d| d.get_temp::<Option<u64>>(drag_id)).flatten();
            let top = ui.cursor().top();
            let n = waiting.len();
            let mut drop_at = None;
            for (i, (j, by)) in waiting.iter().enumerate() {
                let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), JOB_H), Sense::hover());
                let y = r.center().y;
                let hot = ui.rect_contains_pointer(r);
                if j.id == this.id || dragged == Some(j.id) {
                    ui.painter().rect_filled(r, CornerRadius::ZERO, pal.accent_soft());
                } else if hot && dragged.is_none() {
                    ui.painter().rect_filled(r, CornerRadius::ZERO, pal.surface3.gamma_multiply(0.5));
                }
                // the handle: with one job there is nothing to order
                if n > 1 {
                    let h = Rect::from_center_size(Pos2::new(r.left() + 15.0, y), Vec2::new(20.0, JOB_H));
                    let grip =
                        ui.interact(h, id.with(("grip", j.id)), Sense::drag()).on_hover_cursor(CursorIcon::Grab).on_hover_text(tr("Drag to change the order"));
                    let c = if grip.hovered() || grip.dragged() { pal.text } else { pal.subtle };
                    for (dx, dy) in [(-2.5, -4.0), (2.5, -4.0), (-2.5, 0.0), (2.5, 0.0), (-2.5, 4.0), (2.5, 4.0)] {
                        ui.painter().circle_filled(Pos2::new(h.center().x + dx, y + dy), 1.1, c);
                    }
                    if grip.drag_started() {
                        ui.ctx().data_mut(|d| d.insert_temp(drag_id, Some(j.id)));
                    }
                    if grip.dragged() || grip.drag_stopped() {
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                        if let Some(p) = ui.input(|x| x.pointer.latest_pos()) {
                            let slot = (((p.y - top) / JOB_H).round().max(0.0) as usize).min(n);
                            drop_at = Some(slot);
                            if grip.drag_stopped() {
                                act = QueueAct::Move(j.id, crate::sideorder::drop_index(i, slot, false));
                                ui.ctx().data_mut(|d| d.insert_temp(drag_id, None::<u64>));
                                drop_at = None;
                            }
                        }
                    }
                }
                let cancel = Rect::from_center_size(Pos2::new(r.right() - 17.0, y), Vec2::splat(22.0));
                let start = cancel.translate(Vec2::new(-24.0, 0.0));
                let size = if sizes[i] > 0 { fsx::human(sizes[i]) } else { "—".into() };
                let size = ui.painter().layout_no_wrap(size, widgets::tnum(12.0), pal.muted);
                let x1 = start.left() - 8.0 - size.size().x;
                let x0 = r.left() + 27.0;
                let text_r = Rect::from_min_max(Pos2::new(x0, r.top()), Pos2::new(x1 - 8.0, r.bottom()));
                // what, then where to, each cut on its own
                let to = xfertext::to(&j.spec).map(|t| xfertext::short_place(&t)).unwrap_or_default();
                let w = text_r.width();
                let what = cut_line(ui, &xfertext::what(&j.spec), widgets::bold(12.5), pal.text, if to.is_empty() { w } else { w * 0.6 }, 0.4);
                let wx = what.size().x;
                ui.painter().galley(Pos2::new(x0, y - what.size().y / 2.0), what, pal.text);
                if !to.is_empty() {
                    let to = cut_line(ui, &format!("→ {to}"), FontId::proportional(12.5), pal.muted, w - wx - 8.0, 0.6);
                    ui.painter().galley(Pos2::new(x0 + wx + 8.0, y - to.size().y / 2.0), to, pal.muted);
                }
                ui.painter().galley(Pos2::new(x1, y - size.size().y / 2.0), size, pal.muted);
                let t = ui.interact(text_r, id.with(("row", j.id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                let t = t.on_hover_ui(|ui| {
                    ui.label(&j.title);
                    if let Some(b) = by.and_then(|b| jobs.jobs.iter().find(|x| x.id == b)) {
                        ui.colored_label(pal.muted, trf("Waits for: {}", &[&b.title]));
                    }
                });
                if t.clicked() {
                    act = QueueAct::Open(j.id);
                }
                if !jobs.queue.bound(j.id) && row_button(ui, pal, id.with(("start", j.id)), start, "@play", tr("Start now"), true) {
                    act = QueueAct::Start(j.id);
                }
                if row_button(ui, pal, id.with(("cancel", j.id)), cancel, "@close", tr("Remove from the queue"), true) {
                    act = QueueAct::Cancel(j.id);
                }
            }
            if let Some(slot) = drop_at {
                let y = (top + slot as f32 * JOB_H).clamp(ui.clip_rect().top() + 1.0, ui.clip_rect().bottom() - 1.0);
                ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(2.0, pal.accent));
            }
        });
    });
    act
}

/// A box with a question and its buttons, drawn like the ones of the window that ask.
pub fn ask_box(ui: &mut egui::Ui, pal: &Palette, text: &str, add: impl FnOnce(&mut egui::Ui)) {
    let r = egui::Frame::NONE.fill(pal.warn_soft()).corner_radius(CornerRadius::same(7)).inner_margin(egui::Margin::symmetric(9, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(egui::RichText::new(text).font(widgets::bold(13.0)).color(pal.text)).wrap());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            add(ui);
        });
    });
    ui.painter().rect_stroke(r.response.rect, CornerRadius::same(7), Stroke::new(1.0, pal.warn), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Conflict;
    use crate::jobs::{Op, Spec, Status};
    use std::time::Duration;

    /// Three deletions wait for the copy that still reads what they delete (it is asking
    /// something); the last is dragged above the others with the mouse.
    #[test]
    fn a_waiting_job_is_dragged_to_the_top() {
        let base = std::env::temp_dir().join(format!("ryfile-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for d in ["src/a", "src/b", "src/c", "dst/src"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::fs::write(base.join("src/x"), b"new").unwrap();
        std::fs::write(base.join("dst/src/x"), b"old").unwrap();
        let ctx = egui::Context::default();
        crate::setup_fonts(&ctx);
        let mut m = Manager::new(ctx.clone());
        let spec = |op, s: &str| Spec { op, sources: vec![base.join(s)], dest: base.join("dst"), verify: false, policy: Conflict::Ask };
        let first = m.start(spec(Op::Copy, "src"), 0);
        while first.snapshot().status != Status::Waiting {
            std::thread::sleep(Duration::from_millis(5));
        }
        let ids: Vec<u64> = ["src/a", "src/b", "src/c"].iter().map(|s| m.start(spec(Op::Delete, s), 0).id).collect();
        let order = |m: &Manager| m.queue.waiting().iter().map(|w| w.0).collect::<Vec<_>>();
        assert_eq!(order(&m), ids, "they wait for the copy of what they delete");

        let pal = crate::theme::DARK;
        let frame = |events: Vec<egui::Event>| {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 400.0));
            let raw = egui::RawInput { screen_rect: Some(rect), events, ..Default::default() };
            let mut act = QueueAct::None;
            let mut out = ctx.run_ui(raw, |ui| {
                act = queue(ui, &pal, &m, &first, None, &mut true, 150.0);
            });
            out.textures_delta.clear();
            act
        };
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(vec![]);
        frame(vec![]);
        let row = |i: f32| Pos2::new(16.0, HEAD_H + JOB_H * (i + 0.5));
        frame(vec![egui::Event::PointerMoved(row(2.0))]);
        frame(vec![button(row(2.0), true)]);
        frame(vec![egui::Event::PointerMoved(row(1.0))]);
        frame(vec![egui::Event::PointerMoved(row(-0.3))]);
        let QueueAct::Move(id, to) = frame(vec![button(row(-0.3), false)]) else { panic!("the drop moves it") };
        assert_eq!((id, to), (ids[2], 0));
        m.queue.move_to(id, to);
        assert_eq!(order(&m), [ids[2], ids[0], ids[1]]);

        m.cancel_all(first.id);
        while m.jobs.iter().any(|j| !j.snapshot().status.finished()) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(base.join("src/a").exists(), "a cancelled job does nothing");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
