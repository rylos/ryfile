//! Synchronizing the folders of the two panes, from rynas: the two trees compared (what is
//! only on one side, a folder there reported whole; the files on both sides that differ, by
//! size or by date with two seconds of slack, as FAT and SMB keep), every difference shown
//! with what will be done about it, ticked or not, and only then the copies, through the
//! transfer engine ([`Op::Sync`]), and for a mirror the removals, into the trash (deleted
//! for good on a server, which has no trash, after saying so). Local and remote folders
//! alike, on either side.

use super::{Tree, filled, line, plain};
use crate::app::{App, plural};
use crate::config::Conflict;
use crate::egui::{self, Align2, FontId, RichText, Sense, Vec2};
use crate::fsx;
use crate::i18n::{tr, trf};
use crate::jobs::{Expect, Op, Seen, Spec};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};

/// Differences answered at most.
const MAX: usize = 20000;
/// Differences drawn at most.
const SHOWN: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// only on the left
    A,
    /// only on the right
    B,
    NewerA,
    NewerB,
    /// on both, the same date, another size: for the user to decide
    Size,
    /// a file on one side, a folder on the other
    Kind,
    /// a folder or an item that could not be read on a side: nothing is done about it,
    /// nor about its counterpart
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Side {
    pub size: u64,
    pub mtime: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diff {
    /// relative to both roots
    pub path: String,
    pub what: What,
    pub dir: bool,
    pub a: Option<Side>,
    pub b: Option<Side>,
}

#[derive(Debug)]
pub struct Outcome {
    pub diffs: Vec<Diff>,
    pub skipped: u64,
    pub more: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// copies to the right what is new or newer on the left
    #[default]
    Update,
    /// makes the right the same as the left
    Mirror,
    /// both ways: the newer wins
    Both,
}

/// What is done about a difference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    None,
    AtoB,
    BtoA,
    /// removed from the right
    Del,
}

/// What a mode does with a difference (`Act::None`: left alone, for the user).
pub fn action(d: &Diff, mode: Mode) -> Act {
    if matches!(d.what, What::Kind | What::Unreadable) {
        return Act::None;
    }
    match mode {
        Mode::Update => {
            if matches!(d.what, What::A | What::NewerA) {
                Act::AtoB
            } else {
                Act::None
            }
        }
        Mode::Mirror => {
            if d.what == What::B {
                Act::Del
            } else {
                Act::AtoB
            }
        }
        // the same date with another size is for the user to decide
        Mode::Both => match d.what {
            What::A | What::NewerA => Act::AtoB,
            What::B | What::NewerB => Act::BtoA,
            _ => Act::None,
        },
    }
}

/// Whether an action is ticked at once: a mirror also offers to copy over what is newer on
/// the right or the same date with another size, but leaves those for the user to tick.
pub fn preset(d: &Diff, mode: Mode) -> bool {
    action(d, mode) != Act::None && !(mode == Mode::Mirror && matches!(d.what, What::NewerB | What::Size))
}

/// How two files of both sides differ: `None` when alike (two seconds of slack; on a
/// local-time filesystem an hour ± 2 s too, as the same file — or undecided, `Size`, when
/// the sizes differ).
fn verdict(l: Side, r: Side, local_time: bool) -> Option<What> {
    let d = l.mtime - r.mtime;
    if local_time && (d.abs() - 3600).abs() <= 2 {
        return (l.size != r.size).then_some(What::Size);
    }
    if d > 2 {
        Some(What::NewerA)
    } else if d < -2 {
        Some(What::NewerB)
    } else if l.size != r.size {
        Some(What::Size)
    } else {
        None
    }
}

type Kids = BTreeMap<String, Option<(bool, Side)>>;

fn children(t: &Tree, rel: &Path, skipped: &mut u64) -> io::Result<Kids> {
    let l = t.list(rel)?;
    *skipped += l.skipped;
    Ok(l.items.into_iter().map(|(n, it)| (n, it.map(|i| (i.dir, Side { size: i.size, mtime: i.mtime })))).collect())
}

/// The differences between the trees `a` and `b`, sorted by path. A folder that cannot be
/// read on either side is one `Unreadable` difference, its counterpart left alone (never
/// "only on the other side"). An error when a root itself cannot be read. `tick` hears the
/// folders walked and stops it all with an error.
pub fn compare(a: &Tree, b: &Tree, tick: &mut dyn FnMut(u64) -> io::Result<()>) -> io::Result<Outcome> {
    let local_time = a.local_time() || b.local_time();
    let mut diffs = Vec::new();
    let (mut folders, mut skipped, mut more) = (0u64, 0u64, false);
    let mut stack = vec![PathBuf::new()];
    'walk: while let Some(rel) = stack.pop() {
        folders += 1;
        tick(folders)?;
        let (left, right) = match (children(a, &rel, &mut skipped), children(b, &rel, &mut skipped)) {
            (Ok(l), Ok(r)) => (l, r),
            (Err(e), _) | (_, Err(e)) if rel.as_os_str().is_empty() => return Err(e),
            _ => {
                if diffs.len() >= MAX {
                    more = true;
                    break 'walk;
                }
                diffs.push(Diff { path: rel.to_string_lossy().into_owned(), what: What::Unreadable, dir: true, a: None, b: None });
                continue;
            }
        };
        let names: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
        for name in names {
            let path = rel.join(name).to_string_lossy().into_owned();
            let diff = match (left.get(name), right.get(name)) {
                // what cannot be read on one side decides nothing about either side
                (Some(None), _) | (_, Some(None)) => Some(Diff { path, what: What::Unreadable, dir: false, a: None, b: None }),
                (Some(Some((dir, l))), None) => Some(Diff { path, what: What::A, dir: *dir, a: Some(*l), b: None }),
                (None, Some(Some((dir, r)))) => Some(Diff { path, what: What::B, dir: *dir, a: None, b: Some(*r) }),
                (Some(Some((ld, l))), Some(Some((rd, r)))) if ld != rd => Some(Diff { path, what: What::Kind, dir: *ld, a: Some(*l), b: Some(*r) }),
                (Some(Some((true, _))), Some(Some(_))) => {
                    stack.push(rel.join(name));
                    None
                }
                (Some(Some((_, l))), Some(Some((_, r)))) => verdict(*l, *r, local_time).map(|what| Diff { path, what, dir: false, a: Some(*l), b: Some(*r) }),
                (None, None) => None,
            };
            if let Some(d) = diff {
                if diffs.len() >= MAX {
                    more = true;
                    break 'walk;
                }
                diffs.push(d);
            }
        }
    }
    diffs.sort_by(|x, y| x.path.cmp(&y.path));
    Ok(Outcome { diffs, skipped, more })
}

/// What a planned item was seen as, against what it is now: the same size, date and kind.
fn still(seen: Option<Side>, dir: bool, now: Option<(u64, i64, bool)>) -> bool {
    match (seen, now) {
        (None, None) => true,
        (Some(s), Some((size, mtime, d))) => d == dir && (dir || (size == s.size && mtime == s.mtime)),
        _ => false,
    }
}

/// The work of a synchronization, checked against the trees as they are now: what changed
/// on either side since the comparison is left alone.
pub struct Work {
    /// each with both of its sides as compared: the worker checks them again right before
    /// writing it
    pub to_b: Vec<(String, Expect)>,
    pub to_a: Vec<(String, Expect)>,
    pub del: Vec<String>,
    pub changed: usize,
}

/// Both sides of a difference as compared, from the side copied (`flip`: from the right).
pub fn expect_of(d: &Diff, flip: bool) -> Expect {
    let seen = |s: Option<Side>| s.map(|s| Seen { size: s.size, mtime: s.mtime, dir: d.dir });
    let (src, dst) = if flip { (d.b, d.a) } else { (d.a, d.b) };
    Expect { src: seen(src), dst: seen(dst) }
}

pub fn recheck(a: &Tree, b: &Tree, plan: &[(Diff, Act)]) -> Work {
    let mut w = Work { to_b: Vec::new(), to_a: Vec::new(), del: Vec::new(), changed: 0 };
    for (d, act) in plan {
        let p = Path::new(&d.path);
        let (na, nb) = (a.stat(p).unwrap_or(None), b.stat(p).unwrap_or(None));
        if !still(d.a, d.dir, na) || !still(d.b, d.dir, nb) {
            w.changed += 1;
            continue;
        }
        match act {
            Act::AtoB => w.to_b.push((d.path.clone(), expect_of(d, false))),
            Act::BtoA => w.to_a.push((d.path.clone(), expect_of(d, true))),
            Act::Del => w.del.push(d.path.clone()),
            Act::None => {}
        }
    }
    w
}

// ---- the window ----

struct Run {
    cancel: Arc<AtomicBool>,
    folders: Arc<AtomicU64>,
    rx: Receiver<io::Result<Outcome>>,
}

struct Planned {
    d: Diff,
    act: Act,
    on: bool,
}

pub struct SyncDlg {
    a: PathBuf,
    b: PathBuf,
    mode: Mode,
    run: Option<Run>,
    result: Option<Outcome>,
    plan: Vec<Planned>,
    summary: String,
    error: Option<String>,
    confirm: bool,
    checking: Option<Receiver<Work>>,
}

impl Drop for SyncDlg {
    fn drop(&mut self) {
        if let Some(r) = &self.run {
            r.cancel.store(true, Ordering::SeqCst);
        }
    }
}

impl SyncDlg {
    pub fn new(a: PathBuf, b: PathBuf, mode: Mode) -> Self {
        SyncDlg { a, b, mode, run: None, result: None, plan: Vec::new(), summary: String::new(), error: None, confirm: false, checking: None }
    }

    fn reset(&mut self) {
        if let Some(r) = self.run.take() {
            // a comparison still running is of the sides as they were: its answer must not be shown
            r.cancel.store(true, Ordering::SeqCst);
        }
        self.result = None;
        self.plan.clear();
        self.error = None;
        // a check of the plan of the sides as they were: its answer must not be run
        self.checking = None;
        self.confirm = false;
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.reset();
        let cancel = Arc::new(AtomicBool::new(false));
        let folders = Arc::new(AtomicU64::new(0));
        let (tx, rx) = channel();
        let (a, b, c, f, ctx) = (self.a.clone(), self.b.clone(), cancel.clone(), folders.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("ryfile-compare".into())
            .spawn(move || {
                let result = Tree::open(&a).and_then(|ta| {
                    let tb = Tree::open(&b)?;
                    compare(&ta, &tb, &mut |n| {
                        if c.load(Ordering::SeqCst) {
                            return Err(io::Error::from(io::ErrorKind::Interrupted));
                        }
                        f.store(n, Ordering::Relaxed);
                        if n.is_multiple_of(16) {
                            ctx.request_repaint();
                        }
                        Ok(())
                    })
                });
                if !c.load(Ordering::SeqCst) {
                    let _ = tx.send(result);
                }
                ctx.request_repaint();
            })
            .expect("compare thread");
        self.run = Some(Run { cancel, folders, rx });
    }

    fn poll(&mut self) {
        if let Some(run) = &self.run
            && let Ok(r) = run.rx.try_recv()
        {
            self.run = None;
            match r {
                Ok(o) => {
                    let mut s = if o.diffs.is_empty() {
                        tr("The two folders are the same").to_string()
                    } else {
                        let mut s = plural(o.diffs.len(), "difference", "differences");
                        if o.more {
                            s.push_str(" · ");
                            s.push_str(tr("the first ones only"));
                        }
                        s
                    };
                    let unreadable = o.diffs.iter().filter(|d| d.what == What::Unreadable).count();
                    if unreadable > 0 {
                        s.push_str(" · ");
                        s.push_str(&trf("{} could not be read: left alone", &[&fsx::human_count(unreadable as u64)]));
                    }
                    if o.skipped > 0 {
                        s.push_str(" · ");
                        s.push_str(&trf("{} names that are not UTF-8 skipped", &[&fsx::human_count(o.skipped)]));
                    }
                    self.summary = s;
                    self.result = Some(o);
                    self.build();
                }
                Err(e) => self.error = Some(crate::vfs::describe(&e)),
            }
        }
    }

    fn build(&mut self) {
        let Some(o) = &self.result else { return };
        self.plan = o.diffs.iter().map(|d| Planned { d: d.clone(), act: action(d, self.mode), on: preset(d, self.mode) }).collect();
    }

    fn counts(&self) -> (usize, usize, usize) {
        let n = |k| self.plan.iter().filter(|p| p.on && p.act == k).count();
        (n(Act::AtoB), n(Act::BtoA), n(Act::Del))
    }

    /// Files replaced on each side (their current version goes to the trash, or is lost
    /// on a server).
    fn replaced(&self) -> (Vec<String>, Vec<String>) {
        let on = |k| self.plan.iter().filter(move |p| p.on && p.act == k && !p.d.dir);
        (
            on(Act::AtoB).filter(|p| p.d.b.is_some()).map(|p| p.d.path.clone()).collect(),
            on(Act::BtoA).filter(|p| p.d.a.is_some()).map(|p| p.d.path.clone()).collect(),
        )
    }

    fn check_then_run(&mut self, ctx: &egui::Context) {
        let plan: Vec<(Diff, Act)> = self.plan.iter().filter(|p| p.on && p.act != Act::None).map(|p| (p.d.clone(), p.act)).collect();
        let (a, b) = (self.a.clone(), self.b.clone());
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let work = match (Tree::open(&a), Tree::open(&b)) {
                (Ok(ta), Ok(tb)) => recheck(&ta, &tb, &plan),
                _ => Work { to_b: Vec::new(), to_a: Vec::new(), del: Vec::new(), changed: plan.len() },
            };
            let _ = tx.send(work);
            ctx.request_repaint();
        });
        self.checking = Some(rx);
    }
}

enum Want {
    None,
    Close,
    Run(Work),
}

/// The text of a side of a difference: size (or "folder") and date.
fn side_text(s: Option<Side>, dir: bool) -> String {
    match s {
        Some(s) => format!("{} · {}", if dir { tr("folder").to_string() } else { fsx::human(s.size) }, super::when(s.mtime)),
        None => "—".into(),
    }
}

fn what_text(w: What) -> &'static str {
    match w {
        What::A => tr("only on the left"),
        What::B => tr("only on the right"),
        What::NewerA => tr("newer on the left"),
        What::NewerB => tr("newer on the right"),
        What::Size => tr("same date, another size: for you to decide"),
        What::Kind => tr("a file on one side, a folder on the other"),
        What::Unreadable => tr("could not be read: left alone"),
    }
}

/// Why two folders cannot be synchronized, or `None` when they can: the same folder, one
/// inside the other, inside an archive, a phone (it keeps no dates), a server's list of
/// shares.
pub fn refusal(a: &Path, b: &Path) -> Option<&'static str> {
    for p in [a, b] {
        if crate::arcfs::in_archive(p) {
            return Some(tr("Folders inside an archive cannot be synchronized"));
        }
        if let Some((id, parts)) = crate::vfs::split(p) {
            if crate::vfs::connection(&id).is_some_and(|c| c.kind == crate::conns::Kind::Mtp) {
                return Some(tr("A phone keeps no dates for its files: its folders cannot be synchronized"));
            }
            if parts.is_empty() {
                return Some(tr("Open a shared folder of the server first"));
            }
        }
    }
    if a == b {
        return Some(tr("Both panes show the same folder"));
    }
    let real = |p: &Path| if crate::vfs::is_remote(p) { p.to_path_buf() } else { std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()) };
    if real(a) == real(b) {
        return Some(tr("Both panes show the same folder"));
    }
    if crate::jobs::nested(a, b) || crate::jobs::nested(&real(a), &real(b)) {
        return Some(tr("One folder is inside the other: choose two separate ones"));
    }
    None
}

impl App {
    /// "Synchronize folders…": the folder of the active pane (the left side, A) with the
    /// other pane's (B). Always offered: when it cannot start, a toast says why.
    pub fn start_sync(&mut self) {
        if self.tools.sync.is_some() {
            return;
        }
        let t = self.tab();
        if t.panes.len() != 2 {
            self.toast(tr("Open the dual pane (F3) with the two folders to synchronize"), false);
            return;
        }
        let (fa, fb) = (t.focus.min(1), 1 - t.focus.min(1));
        let (Some(a), Some(b)) = (t.panes[fa].dir().map(Path::to_path_buf), t.panes[fb].dir().map(Path::to_path_buf)) else {
            self.toast(tr("Only two folders can be synchronized: not the trash or the recent files"), false);
            return;
        };
        if let Some(why) = refusal(&a, &b) {
            self.toast(why, false);
            return;
        }
        self.tools.sync = Some(SyncDlg::new(a, b, self.cfg.sync_mode));
    }

    pub(super) fn draw_sync(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.tools.sync else { return };
        s.poll();
        let pal = self.pal;
        let mut want = Want::None;
        if let Some(rx) = &s.checking
            && let Ok(w) = rx.try_recv()
        {
            s.checking = None;
            want = Want::Run(w);
        }
        let mut open = true;
        let mut compared = false;
        egui::Window::new(tr("Synchronize folders"))
            .id(egui::Id::unique("ryfile-sync"))
            .title_bar(false)
            .frame(crate::widgets::win_frame(&pal))
            .collapsible(false)
            .default_size([820.0, 580.0])
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .min_width(560.0)
            // a window already widened by the old arithmetic comes back to a sensible size
            .max_width((ctx.content_rect().width() - 40.0).clamp(560.0, 1400.0))
            .show(ctx, |ui| {
                if crate::widgets::window_head(ui, &pal, "@refresh", tr("Synchronize folders"), crate::widgets::Tone::Accent, true) {
                    open = false;
                }
                ui.spacing_mut().item_spacing.y = 8.0;
                // the two ends and the swap between them
                let w = ui.available_width();
                ui.horizontal(|ui| {
                    // each end with its frame (9 px margins, 1 px border) plus the swap button and the
                    // two gaps must stay inside the window: a few pixels over and it widens every frame
                    let gap = ui.spacing().item_spacing.x;
                    let half = ((w - 32.0 - 2.0 * gap) / 2.0).floor().max(100.0);
                    let end = |ui: &mut egui::Ui, p: &Path| {
                        let text = super::shown(p);
                        egui::Frame::NONE
                            .fill(pal.surface2)
                            .stroke(egui::Stroke::new(1.0, pal.border))
                            .corner_radius(7)
                            .inner_margin(egui::Margin::symmetric(9, 6))
                            .show(ui, |ui| {
                                ui.set_width(half - 22.0);
                                let g = super::tail(ui, &text, FontId::monospace(12.0), pal.text, half - 22.0);
                                ui.add(egui::Label::new(g)).on_hover_text(text);
                            });
                    };
                    end(ui, &s.a);
                    if crate::ui::tool_button(ui, "@swap", tr("Swap sides"), true, false, &pal).clicked() {
                        std::mem::swap(&mut s.a, &mut s.b);
                        s.reset();
                    }
                    end(ui, &s.b);
                });
                ui.horizontal_wrapped(|ui| {
                    let modes = [(Mode::Update, tr("Update →")), (Mode::Mirror, tr("Mirror →")), (Mode::Both, tr("Both ↔"))];
                    if crate::widgets::seg(ui, &pal, &mut s.mode, &modes) {
                        s.build();
                    }
                    ui.add_space(10.0);
                    if filled(ui, &pal, tr("Compare"), pal.accent, s.run.is_none()).clicked() {
                        s.start(ui.ctx());
                        compared = true;
                    }
                });
                let hint = match s.mode {
                    Mode::Update => tr("Copies to the right what is new or newer on the left"),
                    Mode::Mirror => tr("Makes the right the same as the left: what the right has in excess goes to the trash"),
                    Mode::Both => tr("Copies both ways: the newer wins"),
                };
                ui.label(RichText::new(hint).color(pal.subtle).size(12.5));
                if let Some(r) = &s.run {
                    let n = r.folders.load(Ordering::Relaxed);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new(if n == 0 { tr("Comparing…").to_string() } else { trf("Comparing: {} folders", &[&fsx::human_count(n)]) })
                                .color(pal.muted)
                                .size(12.5),
                        );
                    });
                }
                if let Some(e) = &s.error {
                    ui.label(RichText::new(e).color(pal.crit));
                }
                if s.result.is_some() {
                    ui.label(RichText::new(&s.summary).strong().size(13.0));
                    if !s.plan.is_empty() {
                        let h = (ui.available_height() - 44.0).max(120.0);
                        super::list_frame(&pal).show(ui, |ui| {
                            ui.set_min_height(h - 10.0);
                            s.draw_list(ui, &pal, h - 10.0);
                        });
                    }
                }
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    let (ab, ba, del) = s.counts();
                    let mut parts = Vec::new();
                    if ab > 0 {
                        parts.push(trf("{} to copy to the right", &[&fsx::human_count(ab as u64)]));
                    }
                    if ba > 0 {
                        parts.push(trf("{} to copy to the left", &[&fsx::human_count(ba as u64)]));
                    }
                    if del > 0 {
                        parts.push(trf("{} to remove on the right", &[&fsx::human_count(del as u64)]));
                    }
                    ui.label(RichText::new(parts.join(" · ")).color(pal.subtle).size(12.5));
                    if s.checking.is_some() {
                        ui.spinner();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if filled(ui, &pal, tr("Synchronize"), pal.accent, ab + ba + del > 0 && s.checking.is_none()).clicked() {
                            let (over_b, over_a) = s.replaced();
                            if del > 0 || !over_b.is_empty() || !over_a.is_empty() {
                                s.confirm = true;
                            } else {
                                s.check_then_run(ui.ctx());
                            }
                        }
                        if plain(ui, tr("Close"), true).clicked() {
                            want = Want::Close;
                        }
                    });
                });
            });
        if compared && self.cfg.sync_mode != s.mode {
            self.cfg.sync_mode = s.mode;
            self.cfg.save();
        }
        if s.confirm {
            let (over_b, over_a) = s.replaced();
            let del: Vec<String> = s.plan.iter().filter(|p| p.on && p.act == Act::Del).map(|p| p.d.path.clone()).collect();
            let (remote_a, remote_b) = (crate::vfs::is_remote(&s.a), crate::vfs::is_remote(&s.b));
            let mut go = None;
            let modal = crate::widgets::modal_block(ctx, egui::Id::unique("ryfile-sync-confirm"), &pal, crate::widgets::DLG_W, |ui| {
                let danger = (remote_b && (!del.is_empty() || !over_b.is_empty())) || (remote_a && !over_a.is_empty());
                let (glyph, title, tone) = if danger {
                    ("@trash", tr("Delete permanently?"), crate::widgets::Tone::Danger)
                } else if !del.is_empty() {
                    ("@trash", tr("Move to the trash?"), crate::widgets::Tone::Accent)
                } else {
                    ("@refresh", tr("Synchronize the folders?"), crate::widgets::Tone::Accent)
                };
                crate::widgets::window_head(ui, &pal, glyph, title, tone, false);
                ui.spacing_mut().item_spacing.y = 8.0;
                // files replaced on each side: their old version goes to that side's trash, or is lost on a server
                let lost = if remote_b { over_b.len() } else { 0 } + if remote_a { over_a.len() } else { 0 };
                let binned = over_b.len() + over_a.len() - lost;
                let n = |k: usize| fsx::human_count(k as u64);
                if binned > 0 {
                    let t = if binned == 1 {
                        tr("{} item replaced: its current version goes to the trash, where it can be restored.")
                    } else {
                        tr("{} items replaced: their current versions go to the trash, where they can be restored.")
                    };
                    ui.label(trf(t, &[&n(binned)]));
                }
                if !del.is_empty() && !remote_b {
                    let t = if del.len() == 1 {
                        tr("{} item the left does not have will go to the trash, where it can be restored.")
                    } else {
                        tr("{} items the left does not have will go to the trash, where they can be restored.")
                    };
                    ui.label(trf(t, &[&n(del.len())]));
                }
                if lost > 0 {
                    let t = if lost == 1 {
                        tr("{} item will be permanently replaced: its current version cannot be restored.")
                    } else {
                        tr("{} items will be permanently replaced: their current versions cannot be restored.")
                    };
                    ui.label(RichText::new(trf(t, &[&n(lost)])).strong().color(pal.crit));
                }
                if !del.is_empty() && remote_b {
                    let t = if del.len() == 1 {
                        tr("{} item will be deleted permanently: it cannot be restored.")
                    } else {
                        tr("{} items will be deleted permanently: they cannot be restored.")
                    };
                    ui.label(RichText::new(trf(t, &[&n(del.len())])).strong().color(pal.crit));
                }
                if lost > 0 || (!del.is_empty() && remote_b) {
                    ui.label(tr("A server has no trash."));
                }
                let items: Vec<String> = del.iter().chain(over_b.iter()).chain(over_a.iter()).cloned().collect();
                egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                    ui.label(RichText::new(super::some_of(&items, 50)).monospace().size(11.5).color(pal.muted));
                });
                ui.horizontal(|ui| {
                    if filled(ui, &pal, tr("Synchronize"), if danger { pal.crit } else { pal.accent }, true).clicked() {
                        go = Some(true);
                    }
                    if plain(ui, tr("Cancel"), true).clicked() {
                        go = Some(false);
                    }
                });
            });
            if modal.should_close() && go.is_none() {
                go = Some(false);
            }
            if let Some(g) = go {
                s.confirm = false;
                if g {
                    s.check_then_run(ctx);
                }
            }
        }
        if !open {
            want = Want::Close;
        }
        match want {
            Want::None => {}
            Want::Close => self.tools.sync = None,
            Want::Run(w) => {
                let (a, b) = (s.a.clone(), s.b.clone());
                self.tools.sync = None;
                if w.changed > 0 {
                    let t = if w.changed == 1 {
                        tr("{} item changed since the comparison: left alone")
                    } else {
                        tr("{} items changed since the comparison: left alone")
                    };
                    self.toast(trf(t, &[&w.changed]), true);
                }
                if w.to_b.is_empty() && w.to_a.is_empty() && w.del.is_empty() {
                    self.toast(tr("Nothing to do"), false);
                    return;
                }
                let job = |list: &[(String, Expect)], from: &Path, to: &Path| Spec {
                    op: Op::Sync { base: from.to_path_buf(), expect: list.iter().map(|(p, e)| (PathBuf::from(p), *e)).collect() },
                    sources: list.iter().map(|(p, _)| from.join(p)).collect(),
                    dest: to.to_path_buf(),
                    verify: false,
                    policy: Conflict::Overwrite,
                };
                if !w.to_b.is_empty() {
                    self.start_job(job(&w.to_b, &a, &b));
                }
                if !w.to_a.is_empty() {
                    self.start_job(job(&w.to_a, &b, &a));
                }
                if !w.del.is_empty() {
                    let op = if crate::vfs::is_remote(&b) { Op::Delete } else { Op::Trash };
                    self.start_job(Spec { op, sources: w.del.iter().map(|p| b.join(p)).collect(), dest: PathBuf::new(), verify: false, policy: Conflict::Ask });
                }
            }
        }
    }
}

impl SyncDlg {
    fn draw_list(&mut self, ui: &mut egui::Ui, pal: &crate::theme::Palette, height: f32) {
        let n = self.plan.len().min(SHOWN);
        let more = self.plan.len() - n;
        let row_h = 22.0;
        let mut flip = None;
        egui::ScrollArea::vertical().max_height(height).auto_shrink([false, false]).show_rows(ui, row_h, n + usize::from(more > 0), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                if i >= n {
                    ui.painter().text(
                        rect.left_center(),
                        Align2::LEFT_CENTER,
                        trf("and {} more", &[&fsx::human_count(more as u64)]),
                        FontId::proportional(12.0),
                        pal.subtle,
                    );
                    continue;
                }
                let p = &self.plan[i];
                let enabled = p.act != Act::None;
                if resp.hovered() && enabled {
                    ui.painter().rect_filled(rect, 4.0, pal.surface_hover);
                }
                let color = if p.act == Act::Del { pal.crit } else { pal.accent };
                super::check(ui, pal, egui::Rect::from_min_size(rect.min, Vec2::new(16.0, row_h)), p.on, enabled, color);
                // what is done, as a badge: a copy on the accent, a removal on red; dimmed
                // when not ticked
                let at = rect.left_center() + Vec2::new(31.0, 0.0);
                let badge = match p.act {
                    Act::AtoB => Some(("@arrowRight", pal.accent, pal.accent_soft())),
                    Act::BtoA => Some(("@arrowLeft", pal.accent, pal.accent_soft())),
                    Act::Del => Some(("@trash", pal.crit, pal.crit_soft())),
                    Act::None => None,
                };
                match badge {
                    Some((glyph, fg, bg)) => {
                        let (fg, bg) = if p.on { (fg, bg) } else { (fg.gamma_multiply(0.45), bg.gamma_multiply(0.5)) };
                        ui.painter().rect_filled(egui::Rect::from_center_size(at, Vec2::new(22.0, 16.0)), 5.0, bg);
                        crate::widgets::glyph(ui.painter(), at, 12.0, glyph, fg);
                    }
                    None => {
                        ui.painter().text(at, Align2::CENTER_CENTER, "·", FontId::proportional(14.0), pal.muted);
                    }
                }
                // the two sides on the right, the path in what is left
                let side_w = 170.0;
                let wide = rect.width() > 620.0;
                let fg = if enabled { pal.text } else { pal.muted };
                let mut right = rect.right();
                if wide {
                    for s in [p.d.b, p.d.a] {
                        let g = line(ui, &side_text(s, p.d.dir), FontId::proportional(11.0), pal.subtle, side_w, None);
                        ui.painter().galley(egui::pos2(right - g.size().x, rect.center().y - g.size().y / 2.0), g, pal.subtle);
                        right -= side_w + 8.0;
                    }
                }
                let path = if p.d.dir { format!("{}/", p.d.path) } else { p.d.path.clone() };
                let x = rect.left() + 44.0;
                let g = line(ui, &path, FontId::monospace(11.5), fg, right - x - 6.0, None);
                ui.painter().galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, fg);
                if resp.clicked() && enabled {
                    flip = Some(i);
                }
                if resp.hovered() {
                    let act = match p.act {
                        Act::AtoB => tr("copy to the right"),
                        Act::BtoA => tr("copy to the left"),
                        Act::Del => tr("remove on the right"),
                        Act::None => tr("nothing is done"),
                    };
                    resp.on_hover_text(format!(
                        "{}\n{} · {}\n{}: {}\n{}: {}",
                        path,
                        what_text(p.d.what),
                        act,
                        tr("Left"),
                        side_text(p.d.a, p.d.dir),
                        tr("Right"),
                        side_text(p.d.b, p.d.dir)
                    ));
                }
            }
        });
        if let Some(i) = flip {
            self.plan[i].on = !self.plan[i].on;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    fn local(p: &Path) -> Tree {
        Tree::Local(p.to_path_buf())
    }

    fn set(p: &Path, t: u64) {
        let f = fs::File::options().write(true).open(p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(t)).unwrap();
    }

    #[test]
    fn compares_two_trees() {
        let base = tempfile::tempdir().unwrap();
        let (a, b) = (base.path().join("a"), base.path().join("b"));
        for d in [&a, &b] {
            fs::create_dir_all(d.join("both")).unwrap();
            fs::create_dir_all(d.join(".Trash-1000")).unwrap();
            fs::write(d.join("same.txt"), "x").unwrap();
        }
        fs::write(a.join(".Trash-1000/gone.txt"), "x").unwrap();
        fs::create_dir_all(a.join("onlya/deep")).unwrap();
        fs::write(a.join("onlya/deep/f"), "x").unwrap();
        fs::write(a.join("both/new.txt"), "new").unwrap();
        fs::write(b.join("both/new.txt"), "old").unwrap();
        fs::write(a.join("both/size.txt"), "1").unwrap();
        fs::write(b.join("both/size.txt"), "22").unwrap();
        fs::write(b.join("onlyb.txt"), "b").unwrap();
        fs::write(a.join("kind"), "f").unwrap();
        fs::create_dir_all(b.join("kind")).unwrap();
        // one second apart: the same date; new.txt newer on the left; size.txt same date
        set(&a.join("same.txt"), 1_000_000);
        set(&b.join("same.txt"), 1_000_001);
        set(&a.join("both/new.txt"), 2_000_000);
        set(&b.join("both/new.txt"), 1_000_000);
        set(&a.join("both/size.txt"), 1_000_000);
        set(&b.join("both/size.txt"), 1_000_002);
        let o = compare(&local(&a), &local(&b), &mut |_| Ok(())).unwrap();
        assert!(!o.more);
        assert_eq!(o.skipped, 0);
        let got: Vec<(&str, What)> = o.diffs.iter().map(|d| (d.path.as_str(), d.what)).collect();
        assert_eq!(got, vec![("both/new.txt", What::NewerA), ("both/size.txt", What::Size), ("kind", What::Kind), ("onlya", What::A), ("onlyb.txt", What::B)]);
        assert!(o.diffs.iter().find(|d| d.path == "onlya").unwrap().dir, "a folder on one side is reported whole");
        // what each mode does about them
        let acts = |m| o.diffs.iter().map(|d| (action(d, m), preset(d, m))).collect::<Vec<_>>();
        use Act::*;
        assert_eq!(acts(Mode::Update), [(AtoB, true), (None, false), (None, false), (AtoB, true), (None, false)]);
        assert_eq!(acts(Mode::Mirror), [(AtoB, true), (AtoB, false), (None, false), (AtoB, true), (Del, true)]);
        assert_eq!(acts(Mode::Both), [(AtoB, true), (None, false), (None, false), (AtoB, true), (BtoA, true)]);
    }

    #[test]
    fn an_unreadable_folder_decides_nothing() {
        use std::os::unix::fs::PermissionsExt;
        // root reads everything: nothing to see then
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let (a, b) = (base.path().join("a"), base.path().join("b"));
        for d in [&a, &b] {
            fs::create_dir_all(d.join("sub")).unwrap();
            fs::write(d.join("sub/f"), "x").unwrap();
        }
        fs::write(b.join("sub/only_b"), "b").unwrap();
        fs::set_permissions(a.join("sub"), fs::Permissions::from_mode(0o000)).unwrap();
        let o = compare(&local(&a), &local(&b), &mut |_| Ok(())).unwrap();
        fs::set_permissions(a.join("sub"), fs::Permissions::from_mode(0o755)).unwrap();
        let got: Vec<(&str, What)> = o.diffs.iter().map(|d| (d.path.as_str(), d.what)).collect();
        // never "only_b" as only on the right (a mirror would delete it)
        assert_eq!(got, [("sub", What::Unreadable)]);
        assert_eq!(action(&o.diffs[0], Mode::Mirror), Act::None);
        // a root that cannot be read is an error, not "everything is only on the other side"
        assert!(compare(&local(&a.join("missing")), &local(&b), &mut |_| Ok(())).is_err());
    }

    #[test]
    fn local_times_an_hour_apart_are_alike() {
        let s = |size, mtime| Side { size, mtime };
        assert_eq!(verdict(s(1, 10_000), s(1, 10_000 - 3600), false), Some(What::NewerA));
        assert_eq!(verdict(s(1, 10_000), s(1, 10_000 - 3601), true), None);
        assert_eq!(verdict(s(1, 10_000), s(2, 10_000 + 3599), true), Some(What::Size));
        assert_eq!(verdict(s(1, 10_000), s(1, 10_001), true), None);
        assert_eq!(verdict(s(1, 10_000), s(1, 9_000), true), Some(What::NewerA));
    }

    #[test]
    fn what_changed_since_the_comparison_is_left_alone() {
        let base = tempfile::tempdir().unwrap();
        let (a, b) = (base.path().join("a"), base.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("x"), "x").unwrap();
        fs::write(a.join("y"), "y").unwrap();
        fs::write(b.join("z"), "z").unwrap();
        let (ta, tb) = (local(&a), local(&b));
        let o = compare(&ta, &tb, &mut |_| Ok(())).unwrap();
        let plan: Vec<(Diff, Act)> = o.diffs.iter().map(|d| (d.clone(), action(d, Mode::Mirror))).collect();
        // y changed on the left, and z appeared meanwhile... on the left too
        fs::write(a.join("y"), "longer now").unwrap();
        fs::write(a.join("z"), "z").unwrap();
        let w = recheck(&ta, &tb, &plan);
        let to_b: Vec<&str> = w.to_b.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!((to_b, w.del, w.changed), (vec!["x"], Vec::<String>::new(), 2));
        // the worker gets x as compared: on the left, nothing on the right
        let e = w.to_b[0].1;
        assert!(e.src.is_some_and(|s| s.size == 1 && !s.dir) && e.dst.is_none());
    }

    #[test]
    fn what_is_expected_follows_the_direction() {
        let d = Diff { path: "f".into(), what: What::NewerB, dir: false, a: Some(Side { size: 1, mtime: 10 }), b: Some(Side { size: 2, mtime: 20 }) };
        let seen = |size, mtime| Some(Seen { size, mtime, dir: false });
        assert_eq!(expect_of(&d, false), Expect { src: seen(1, 10), dst: seen(2, 20) });
        assert_eq!(expect_of(&d, true), Expect { src: seen(2, 20), dst: seen(1, 10) });
        let e = expect_of(&d, true);
        assert!(e.holds(seen(2, 20), seen(1, 10)));
        assert!(!e.holds(seen(2, 21), seen(1, 10)), "the source changed");
        assert!(!e.holds(seen(2, 20), None), "the target went away");
        // a folder is merged into: its date does not count, its kind does
        let dir = |mtime| Some(Seen { size: 0, mtime, dir: true });
        let f = Expect { src: dir(1), dst: None };
        assert!(f.holds(dir(99), None));
        assert!(!f.holds(seen(0, 1), None));
        assert!(!f.holds(dir(1), dir(1)), "something appeared on the other side");
    }

    #[test]
    fn nested_or_same_folders_are_refused() {
        let base = tempfile::tempdir().unwrap();
        let (a, b) = (base.path().join("a"), base.path().join("b"));
        fs::create_dir_all(a.join("in")).unwrap();
        fs::create_dir_all(&b).unwrap();
        assert!(refusal(&a, &b).is_none());
        assert!(refusal(&a, &a).is_some());
        assert!(refusal(&a, &a.join("in")).is_some());
        assert!(refusal(&a.join("in"), &a).is_some());
        // the same folder through a link
        std::os::unix::fs::symlink(&a, base.path().join("link")).unwrap();
        assert!(refusal(&base.path().join("link"), &a).is_some());
        assert!(refusal(&base.path().join("link"), &a.join("in")).is_some());
    }

    #[test]
    fn names_that_are_not_utf8_are_skipped_and_counted() {
        use std::os::unix::ffi::OsStrExt;
        let base = tempfile::tempdir().unwrap();
        let (a, b) = (base.path().join("a"), base.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(b.join(std::ffi::OsStr::from_bytes(b"caf\xe9")), "x").unwrap();
        let o = compare(&local(&a), &local(&b), &mut |_| Ok(())).unwrap();
        assert!(o.diffs.is_empty(), "a lossy path is never offered for deletion");
        assert_eq!(o.skipped, 1);
    }
}
