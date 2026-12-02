//! The duplicate finder ("Find duplicates…"), from rynas: files alike under a folder, in
//! groups. Files of the same size are candidates (and of the same name, by name); by
//! content their first and last 64 KiB are hashed first, and only those still alike are
//! read whole (xxh3-128). Hard links to one file are one file. The copies picked go to the
//! trash (on a server, which has no trash, they are deleted for good after an explicit
//! confirmation), and one copy of each group always stays: checked again, on the files as
//! they are then, just before anything goes.

use super::{Tree, filled, line, plain, small};
use crate::app::{App, plural};
use crate::config::Conflict;
use crate::egui::{self, Align2, FontId, RichText, Sense, Vec2};
use crate::fsx;
use crate::i18n::{tr, trf};
use crate::jobs::{Op, Spec};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What is hashed at each end of a file before the whole of it.
const EDGE: u64 = 64 * 1024;
/// Groups answered at most (the ones with the most room wasted).
const MAX_GROUPS: usize = 5000;
/// Files looked at at most: past this the search stops and says so (`more`).
const MAX_FILES: u64 = 500_000;
/// Groups drawn at most.
const SHOWN: usize = 1000;
const TICK: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum By {
    /// the content, read (safe)
    #[default]
    Content,
    /// name and size, nothing read (fast): listed only, never picked for deletion
    Name,
}

/// The sizes offered as the smallest looked at.
const MINS: [u64; 5] = [1, 1 << 20, 10 << 20, 100 << 20, 1 << 30];

#[derive(Clone, Debug)]
pub struct Found {
    /// below the root
    pub rel: String,
    pub size: u64,
    pub mtime: i64,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub size: u64,
    pub items: Vec<Found>,
}

#[derive(Debug)]
pub struct Outcome {
    pub groups: Vec<Group>,
    pub scanned: u64,
    /// names that are not UTF-8, never acted on
    pub skipped: u64,
    /// the search stopped at a limit
    pub more: bool,
}

/// How far a search is.
#[derive(Clone, Copy, Debug, Default)]
pub enum Tick {
    #[default]
    Start,
    /// reading the folders: files seen
    Scan(u64),
    /// comparing the content: bytes read of bytes to read
    Hash(u64, u64),
}

/// The walk: regular files below the root, never through a link, at most [`MAX_FILES`].
/// A subfolder that cannot be read is left out; the root itself is an error. Answers
/// (files seen, names skipped, whether it stopped at the limit).
fn walk(tree: &Tree, mut visit: impl FnMut(&Path, &super::Item) -> io::Result<()>) -> io::Result<(u64, u64, bool)> {
    let (mut files, mut skipped) = (0u64, 0u64);
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let listing = match tree.list(&rel) {
            Ok(l) => l,
            Err(e) if rel.as_os_str().is_empty() => return Err(e),
            Err(_) => continue,
        };
        skipped += listing.skipped;
        for (name, item) in listing.items {
            let Some(item) = item else { continue };
            if item.dir {
                stack.push(rel.join(&name));
                continue;
            }
            // a link is not followed, a device or a pipe is not read
            if !item.file {
                continue;
            }
            if files >= MAX_FILES {
                return Ok((files, skipped, true));
            }
            files += 1;
            visit(&rel, &item)?;
        }
    }
    Ok((files, skipped, false))
}

/// The groups of files alike under `tree`. `tick` hears how far it is (throttled) and stops
/// it all with an error.
pub fn find(tree: &Tree, by: By, min: u64, tick: &mut dyn FnMut(Tick) -> io::Result<()>) -> io::Result<Outcome> {
    let min = min.max(1);
    // 1. the files by key (size; by name also the name in lower case), once per inode
    let mut by_key: HashMap<(u64, String), Vec<Found>> = HashMap::new();
    let mut inodes: HashSet<(u64, u64)> = HashSet::new();
    let mut scanned = 0u64;
    let mut at = Instant::now();
    let (_, skipped, more_files) = walk(tree, |rel, it| {
        scanned += 1;
        if at.elapsed() > TICK {
            at = Instant::now();
            tick(Tick::Scan(scanned))?;
        }
        if it.size < min || it.ino.is_some_and(|i| !inodes.insert(i)) {
            return Ok(());
        }
        let name = if by == By::Name { it.name.to_lowercase() } else { String::new() };
        let path = rel.join(&it.name).to_string_lossy().into_owned();
        by_key.entry((it.size, name)).or_default().push(Found { rel: path, size: it.size, mtime: it.mtime });
        Ok(())
    })?;
    drop(inodes);
    let mut candidates: Vec<Vec<Found>> = by_key.into_values().filter(|v| v.len() > 1).collect();
    if by == By::Content {
        // 2. the edges, then 3. the whole of what is still alike
        let total: u64 = candidates.iter().flatten().map(|f| f.size).sum();
        let mut done = 0u64;
        tick(Tick::Hash(0, total))?;
        let mut next = Vec::new();
        for group in candidates {
            for g in split(group, |f| edges(tree, f))? {
                let bytes = g.iter().map(|f| f.size).sum::<u64>();
                if g.len() < 2 || g[0].size <= 2 * EDGE {
                    // alone, or the edges were the whole file
                    done += bytes;
                    if g.len() > 1 {
                        next.push(g);
                    }
                    continue;
                }
                let mut whole = |f: &Found| {
                    full(tree, f, &mut |n| {
                        done += n;
                        if at.elapsed() > TICK {
                            at = Instant::now();
                            tick(Tick::Hash(done, total))?;
                        }
                        Ok(())
                    })
                };
                next.extend(split(g, &mut whole)?.into_iter().filter(|g| g.len() > 1));
            }
            if at.elapsed() > TICK {
                at = Instant::now();
                tick(Tick::Hash(done, total))?;
            }
        }
        candidates = next;
    }
    // the most room wasted first
    candidates.sort_by_key(|g| std::cmp::Reverse(g[0].size.saturating_mul(g.len() as u64 - 1)));
    let more = more_files || candidates.len() > MAX_GROUPS;
    let groups = candidates
        .into_iter()
        .take(MAX_GROUPS)
        .map(|mut g| {
            g.sort_by(|a, b| a.rel.cmp(&b.rel));
            Group { size: g[0].size, items: g }
        })
        .collect();
    Ok(Outcome { groups, scanned, skipped, more })
}

/// Splits a group by a key; a file that cannot be read drops out.
fn split<K: std::hash::Hash + Eq>(group: Vec<Found>, mut key: impl FnMut(&Found) -> io::Result<Option<K>>) -> io::Result<Vec<Vec<Found>>> {
    let mut parts: HashMap<K, Vec<Found>> = HashMap::new();
    for f in group {
        if let Some(k) = key(&f)? {
            parts.entry(k).or_default().push(f);
        }
    }
    Ok(parts.into_values().collect())
}

/// The first and last 64 KiB; None when the file cannot be read (or changed size).
fn edges(tree: &Tree, f: &Found) -> io::Result<Option<u128>> {
    let Ok(mut r) = tree.reader(Path::new(&f.rel)) else { return Ok(None) };
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0u8; EDGE.min(f.size) as usize];
    if r.read_exact(&mut buf).is_err() {
        return Ok(None);
    }
    h.update(&buf);
    if f.size > EDGE {
        let tail = EDGE.min(f.size - EDGE);
        let mut buf = vec![0u8; tail as usize];
        if r.seek(SeekFrom::Start(f.size - tail)).is_err() || r.read_exact(&mut buf).is_err() {
            return Ok(None);
        }
        h.update(&buf);
    }
    Ok(Some(h.digest128()))
}

/// The whole file; `tick` hears of every chunk and stops all with an error.
fn full(tree: &Tree, f: &Found, tick: &mut dyn FnMut(u64) -> io::Result<()>) -> io::Result<Option<u128>> {
    let Ok(mut r) = tree.reader(Path::new(&f.rel)) else { return Ok(None) };
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Ok(None),
        };
        h.update(&buf[..n]);
        tick(n as u64)?;
    }
    Ok(Some(h.digest128()))
}

/// The copies picked that may go: each still as it was found, and never the last copy of
/// its group still as found. Answers (the paths that may go, how many were left alone).
/// `now` tells what a file is now (size, date), `None` when it is gone.
pub fn guard(groups: &[Group], picked: &HashSet<String>, now: impl Fn(&str) -> Option<(u64, i64)>) -> (Vec<String>, usize) {
    let mut go = Vec::new();
    let mut refused = 0;
    for g in groups {
        if !g.items.iter().any(|i| picked.contains(&i.rel)) {
            continue;
        }
        let same = |i: &Found| now(&i.rel) == Some((g.size, i.mtime));
        let mut ok: Vec<&Found> = Vec::new();
        let mut kept_alike = 0;
        for i in &g.items {
            let alike = same(i);
            if picked.contains(&i.rel) {
                if alike {
                    ok.push(i);
                } else {
                    refused += 1;
                }
            } else if alike {
                kept_alike += 1;
            }
        }
        if kept_alike == 0 {
            // the copy that was to stay changed or went: nothing of this group goes
            refused += ok.len();
            continue;
        }
        go.extend(ok.into_iter().map(|i| i.rel.clone()));
    }
    (go, refused)
}

// ---- the window ----

struct Run {
    cancel: Arc<AtomicBool>,
    tick: Arc<Mutex<Tick>>,
    rx: Receiver<io::Result<Outcome>>,
}

pub struct Dupes {
    pub root: PathBuf,
    by: By,
    min: u64,
    run: Option<Run>,
    result: Option<Outcome>,
    /// compared by name and size only: listed, never picked (nothing was read)
    list_only: bool,
    /// the summary line, recomputed when the groups change
    summary: String,
    picked: HashSet<String>,
    confirm: bool,
    /// the final check before deleting, on its thread
    checking: Option<Receiver<(Vec<String>, usize)>>,
    error: Option<String>,
}

impl Drop for Dupes {
    fn drop(&mut self) {
        if let Some(r) = &self.run {
            r.cancel.store(true, Ordering::SeqCst);
        }
    }
}

/// The options last used, offered again.
static LAST: Mutex<(By, u64)> = Mutex::new((By::Content, 1 << 20));

impl Dupes {
    pub fn new(root: PathBuf) -> Self {
        let (by, min) = *LAST.lock().unwrap();
        Dupes {
            root,
            by,
            min,
            run: None,
            result: None,
            list_only: false,
            summary: String::new(),
            picked: HashSet::new(),
            confirm: false,
            checking: None,
            error: None,
        }
    }

    fn remote(&self) -> bool {
        crate::vfs::is_remote(&self.root)
    }

    fn start(&mut self, ctx: &egui::Context) {
        *LAST.lock().unwrap() = (self.by, self.min);
        if let Some(r) = &self.run {
            r.cancel.store(true, Ordering::SeqCst);
        }
        self.result = None;
        self.picked.clear();
        self.error = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let tick = Arc::new(Mutex::new(Tick::Start));
        let (tx, rx) = channel();
        let (root, by, min, c, t, ctx) = (self.root.clone(), self.by, self.min, cancel.clone(), tick.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("ryfile-dupes".into())
            .spawn(move || {
                let result = Tree::open(&root).and_then(|tree| {
                    find(&tree, by, min, &mut |k| {
                        if c.load(Ordering::SeqCst) {
                            return Err(io::Error::from(io::ErrorKind::Interrupted));
                        }
                        *t.lock().unwrap() = k;
                        ctx.request_repaint();
                        Ok(())
                    })
                });
                if !c.load(Ordering::SeqCst) {
                    let _ = tx.send(result);
                }
                ctx.request_repaint();
            })
            .expect("dupes thread");
        self.run = Some(Run { cancel, tick, rx });
    }

    fn poll(&mut self) {
        if let Some(run) = &self.run
            && let Ok(r) = run.rx.try_recv()
        {
            self.run = None;
            match r {
                Ok(o) => {
                    self.list_only = self.by == By::Name;
                    self.result = Some(o);
                    self.summarize(true);
                }
                Err(e) => self.error = Some(crate::vfs::describe(&e)),
            }
        }
    }

    fn wasted(&self) -> u64 {
        self.result.as_ref().map_or(0, |o| o.groups.iter().map(|g| g.size * (g.items.len() as u64 - 1)).sum())
    }

    /// The line over the list: after a search, or after copies went away (`fresh` false).
    fn summarize(&mut self, fresh: bool) {
        let Some(o) = &self.result else { return };
        let groups = |n: usize| plural(n, "group", "groups");
        let mut s = if o.groups.is_empty() {
            if fresh { trf("No duplicates among {} files", &[&fsx::human_count(o.scanned)]) } else { tr("No duplicates left").into() }
        } else if fresh {
            let mut s = trf("{} among {} files · {} to free", &[&groups(o.groups.len()), &fsx::human_count(o.scanned), &fsx::human(self.wasted())]);
            if o.more {
                s.push_str(" · ");
                s.push_str(tr("the biggest groups only"));
            }
            s
        } else {
            trf("{} still to handle · {} to free", &[&groups(o.groups.len()), &fsx::human(self.wasted())])
        };
        if fresh && self.list_only && !o.groups.is_empty() {
            s.push_str(" · ");
            s.push_str(tr("compared by name and size: listed only, nothing is deleted from here"));
        }
        if fresh && o.skipped > 0 {
            s.push_str(" · ");
            s.push_str(&trf("{} names that are not UTF-8 skipped", &[&fsx::human_count(o.skipped)]));
        }
        self.summary = s;
    }

    fn selected_bytes(&self) -> u64 {
        self.result.as_ref().map_or(0, |o| o.groups.iter().map(|g| g.size * g.items.iter().filter(|i| self.picked.contains(&i.rel)).count() as u64).sum())
    }

    /// "all but the oldest" and the others: in every group shown, all but the one to keep.
    fn pick(&mut self, keep: Option<fn(&Found, &Found) -> std::cmp::Ordering>) {
        self.picked.clear();
        let (Some(o), Some(order), false) = (&self.result, keep, self.list_only) else { return };
        // the groups shown only: what is not on screen is never picked unseen
        for g in o.groups.iter().take(SHOWN) {
            let mut sorted: Vec<&Found> = g.items.iter().collect();
            sorted.sort_by(|a, b| order(a, b));
            let keep = sorted[0].rel.clone();
            self.picked.extend(g.items.iter().filter(|i| i.rel != keep).map(|i| i.rel.clone()));
        }
    }

    /// Ticks or unticks a copy; the last copy of a group cannot be ticked. Answers false
    /// when it was refused.
    fn toggle(&mut self, gi: usize, rel: &str) -> bool {
        if self.picked.remove(rel) {
            return true;
        }
        let Some(g) = self.result.as_ref().and_then(|o| o.groups.get(gi)) else { return true };
        if g.items.iter().all(|i| i.rel == rel || self.picked.contains(&i.rel)) {
            return false;
        }
        self.picked.insert(rel.to_string());
        true
    }

    /// Starts the final check on a thread: what is still as found may go.
    fn check_then_delete(&mut self, ctx: &egui::Context) {
        let Some(o) = &self.result else { return };
        let groups: Vec<Group> = o.groups.iter().filter(|g| g.items.iter().any(|i| self.picked.contains(&i.rel))).cloned().collect();
        let picked = self.picked.clone();
        let root = self.root.clone();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let now = |rel: &str| -> Option<(u64, i64)> {
                let p = root.join(rel);
                let e = crate::vfs::stat(&p).ok()?;
                (e.kind == fsx::Kind::File).then_some((e.size, e.mtime))
            };
            let _ = tx.send(guard(&groups, &picked, now));
            ctx.request_repaint();
        });
        self.checking = Some(rx);
    }
}

/// What the window asks of the application, after it is drawn.
enum Want {
    None,
    Close,
    Show(PathBuf),
    Delete(Vec<PathBuf>, usize),
    Toast(String),
}

impl App {
    /// "Find duplicates…" for the folder `root`.
    pub fn find_duplicates(&mut self, root: PathBuf) {
        self.tools.dupes = Some(Dupes::new(root));
    }

    pub(super) fn draw_dupes(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.tools.dupes else { return };
        d.poll();
        let pal = self.pal;
        let mut want = Want::None;
        if let Some(rx) = &d.checking
            && let Ok((go, refused)) = rx.try_recv()
        {
            d.checking = None;
            let sent: HashSet<String> = go.iter().cloned().collect();
            // the dialog stays: the copies sent away leave their groups, a group of one is no group
            if let Some(o) = &mut d.result {
                for g in &mut o.groups {
                    g.items.retain(|i| !sent.contains(&i.rel));
                }
                o.groups.retain(|g| g.items.len() > 1);
            }
            d.picked.clear();
            d.summarize(false);
            let paths = go.iter().map(|r| d.root.join(r)).collect();
            want = Want::Delete(paths, refused);
        }
        let name = d.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| super::shown(&d.root));
        let mut open = true;
        let title = trf("Duplicates in “{}”", &[&name]);
        egui::Window::new(&title)
            .id(egui::Id::unique("ryfile-dupes"))
            .title_bar(false)
            .frame(crate::widgets::win_frame(&pal))
            .collapsible(false)
            .default_size([760.0, 560.0])
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .min_width(520.0)
            .show(ctx, |ui| {
                if crate::widgets::window_head(ui, &pal, "@copy", &title, crate::widgets::Tone::Accent, true) {
                    open = false;
                }
                ui.spacing_mut().item_spacing.y = 8.0;
                let busy = d.run.is_some();
                // the options
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(RichText::new(tr("Compare")).color(pal.muted));
                    crate::widgets::seg(ui, &pal, &mut d.by, &[(By::Content, tr("the content (safe)")), (By::Name, tr("name and size (fast)"))]);
                    ui.add_space(10.0);
                    ui.label(RichText::new(tr("Minimum size")).color(pal.muted));
                    let label = |m: u64| {
                        if m <= 1 {
                            tr("any").to_string()
                        } else if m >= 1 << 30 {
                            format!("{} GiB", m >> 30)
                        } else {
                            format!("{} MiB", m >> 20)
                        }
                    };
                    egui::ComboBox::from_id_salt("dupes-min").selected_text(label(d.min)).show_ui(ui, |ui| {
                        for m in MINS {
                            ui.selectable_value(&mut d.min, m, label(m));
                        }
                    });
                    ui.add_space(10.0);
                    if filled(ui, &pal, tr("Find"), pal.accent, !busy).clicked() {
                        d.start(ui.ctx());
                    }
                });
                if let Some(run) = &d.run {
                    let t = *run.tick.lock().unwrap();
                    let (text, frac) = match t {
                        Tick::Start => (tr("Reading the folders…").to_string(), None),
                        Tick::Scan(n) => (trf("Reading the folders: {} files", &[&fsx::human_count(n)]), None),
                        Tick::Hash(a, b) => (
                            trf("Comparing the content: {} of {}", &[&fsx::human(a), &fsx::human(b)]),
                            Some(if b == 0 { 0.0 } else { (a as f32 / b as f32).min(1.0) }),
                        ),
                    };
                    ui.label(RichText::new(text).color(pal.muted).size(12.5));
                    let bar = egui::ProgressBar::new(frac.unwrap_or(0.0)).desired_height(4.0).fill(pal.accent);
                    ui.add(if frac.is_none() { bar.animate(true) } else { bar });
                }
                if let Some(e) = &d.error {
                    ui.label(RichText::new(e).color(pal.crit));
                }
                if d.result.is_some() {
                    ui.label(RichText::new(&d.summary).strong().size(13.0));
                    let any = d.result.as_ref().is_some_and(|o| !o.groups.is_empty());
                    if !d.list_only && any {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new(tr("Select:")).color(pal.subtle).size(12.5));
                            if small(ui, tr("all but the oldest"), true).clicked() {
                                d.pick(Some(|a, b| a.mtime.cmp(&b.mtime)));
                            }
                            if small(ui, tr("all but the newest"), true).clicked() {
                                d.pick(Some(|a, b| b.mtime.cmp(&a.mtime)));
                            }
                            if small(ui, tr("all but the shortest path"), true).clicked() {
                                d.pick(Some(|a, b| a.rel.len().cmp(&b.rel.len()).then_with(|| a.rel.cmp(&b.rel))));
                            }
                            if small(ui, tr("none"), true).clicked() {
                                d.pick(None);
                            }
                        });
                    }
                    if any {
                        let foot = 44.0;
                        let h = (ui.available_height() - foot).max(120.0);
                        super::list_frame(&pal).show(ui, |ui| {
                            ui.set_min_height(h - 10.0);
                            if let Some(w) = d.draw_list(ui, &pal, h - 10.0) {
                                want = w;
                            }
                        });
                    }
                }
                // the foot
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    if !d.picked.is_empty() {
                        let n = d.picked.len();
                        let s = trf("{} selected · {}", &[&fsx::human_count(n as u64), &fsx::human(d.selected_bytes())]);
                        ui.label(RichText::new(s).color(pal.subtle).size(12.5));
                    }
                    if d.checking.is_some() {
                        ui.spinner();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !d.list_only && d.result.is_some() {
                            let label = if d.remote() { tr("Delete permanently") } else { tr("Move to the trash") };
                            if filled(ui, &pal, label, pal.crit, !d.picked.is_empty() && d.checking.is_none()).clicked() {
                                d.confirm = true;
                            }
                        }
                        if plain(ui, tr("Close"), true).clicked() {
                            want = Want::Close;
                        }
                    });
                });
            });
        if d.confirm {
            let remote = d.remote();
            let list: Vec<String> = {
                let mut v: Vec<String> = d.picked.iter().cloned().collect();
                v.sort();
                v
            };
            let mut go = None;
            let modal = crate::widgets::modal_block(ctx, egui::Id::unique("ryfile-dupes-confirm"), &pal, 480.0, |ui| {
                crate::widgets::window_head(
                    ui,
                    &pal,
                    "@trash",
                    if remote { tr("Delete permanently?") } else { tr("Move to the trash?") },
                    crate::widgets::Tone::Danger,
                    false,
                );
                ui.spacing_mut().item_spacing.y = 8.0;
                let n = list.len();
                if remote {
                    let t = if n == 1 {
                        tr("{} item will be deleted permanently: it cannot be restored.")
                    } else {
                        tr("{} items will be deleted permanently: they cannot be restored.")
                    };
                    ui.label(RichText::new(crate::i18n::trf(t, &[&fsx::human_count(n as u64)])).strong().color(pal.crit));
                    ui.label(tr("A server has no trash."));
                } else {
                    let t = if n == 1 {
                        tr("{} item will go to the trash, where it can be restored.")
                    } else {
                        tr("{} items will go to the trash, where they can be restored.")
                    };
                    ui.label(crate::i18n::trf(t, &[&fsx::human_count(n as u64)]));
                }
                egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                    ui.label(RichText::new(super::some_of(&list, 50)).monospace().size(11.5).color(pal.muted));
                });
                ui.horizontal(|ui| {
                    let label = if remote { tr("Delete") } else { tr("Move to the trash") };
                    if filled(ui, &pal, label, if remote { pal.crit } else { pal.accent }, true).clicked() {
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
                d.confirm = false;
                if g {
                    d.check_then_delete(ctx);
                }
            }
        }
        if !open {
            want = Want::Close;
        }
        match want {
            Want::None => {}
            Want::Close => self.tools.dupes = None,
            Want::Toast(t) => self.toast(t, false),
            Want::Show(p) => {
                self.tools.dupes = None;
                if let Some(parent) = p.parent() {
                    self.navigate(crate::pane::Loc::Dir(parent.to_path_buf()));
                    self.pane_mut().select_after = Some(vec![p]);
                }
            }
            Want::Delete(paths, refused) => {
                if refused > 0 {
                    let t = if refused == 1 {
                        tr("{} copy changed since it was looked at: left alone")
                    } else {
                        tr("{} copies changed since they were looked at: left alone")
                    };
                    self.toast(crate::i18n::trf(t, &[&refused]), true);
                }
                if !paths.is_empty() {
                    let op = if paths.iter().any(|p| crate::vfs::is_remote(p)) { Op::Delete } else { Op::Trash };
                    self.start_job(Spec { op, sources: paths, dest: PathBuf::new(), verify: false, policy: Conflict::Ask });
                }
            }
        }
    }
}

impl Dupes {
    /// The groups, a header and its copies each; answers what a click asked for.
    fn draw_list(&mut self, ui: &mut egui::Ui, pal: &crate::theme::Palette, height: f32) -> Option<Want> {
        enum Row {
            Head(usize),
            Item(usize, usize),
            More(usize),
        }
        let o = self.result.as_ref()?;
        let mut rows = Vec::new();
        for (gi, g) in o.groups.iter().enumerate().take(SHOWN) {
            rows.push(Row::Head(gi));
            rows.extend((0..g.items.len()).map(|ii| Row::Item(gi, ii)));
        }
        if o.groups.len() > SHOWN {
            rows.push(Row::More(o.groups.len() - SHOWN));
        }
        let mut want = None;
        let mut flip: Option<(usize, String)> = None;
        let row_h = 22.0;
        egui::ScrollArea::vertical().max_height(height).auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in &rows[range] {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                match *row {
                    Row::Head(gi) => {
                        let g = &o.groups[gi];
                        let t = trf("{} copies of {}", &[&fsx::human_count(g.items.len() as u64), &fsx::human(g.size)]);
                        ui.painter().text(rect.left_bottom() + Vec2::new(0.0, -4.0), Align2::LEFT_BOTTOM, t, FontId::proportional(11.5), pal.subtle);
                    }
                    Row::More(n) => {
                        ui.painter().text(
                            rect.left_center(),
                            Align2::LEFT_CENTER,
                            trf("and {} more", &[&fsx::human_count(n as u64)]),
                            FontId::proportional(12.0),
                            pal.subtle,
                        );
                    }
                    Row::Item(gi, ii) => {
                        let it = &o.groups[gi].items[ii];
                        let on = self.picked.contains(&it.rel);
                        if resp.hovered() {
                            ui.painter().rect_filled(rect, 4.0, pal.surface_hover);
                        }
                        let mut x = rect.left();
                        if !self.list_only {
                            super::check(ui, pal, egui::Rect::from_min_size(rect.min, Vec2::new(18.0, row_h)), on, true, pal.crit);
                            x += 24.0;
                        }
                        // the show button, the date, then the path in what is left
                        let show = egui::Rect::from_center_size(rect.right_center() - Vec2::new(12.0, 0.0), Vec2::new(22.0, 20.0));
                        let sresp = ui.interact(show, ui.scope_id().with(("dup-show", gi, ii)), Sense::click()).on_hover_text(tr("Show in folder"));
                        let ic = if sresp.hovered() { pal.accent } else { pal.muted };
                        crate::widgets::glyph(ui.painter(), show.center(), 14.0, "@forward", ic);
                        let date = super::when(it.mtime);
                        let dg = line(ui, &date, FontId::proportional(11.5), pal.subtle, 200.0, None);
                        let dx = show.left() - 8.0 - dg.size().x;
                        ui.painter().galley(egui::pos2(dx, rect.center().y - dg.size().y / 2.0), dg, pal.subtle);
                        let full = super::shown(&self.root.join(&it.rel));
                        let color = if on { pal.crit } else { pal.text };
                        let pg = line(ui, &it.rel, FontId::monospace(11.5), color, dx - 10.0 - x, on.then(|| pal.crit.gamma_multiply(0.5)));
                        ui.painter().galley(egui::pos2(x, rect.center().y - pg.size().y / 2.0), pg, color);
                        if sresp.clicked() {
                            want = Some(Want::Show(self.root.join(&it.rel)));
                        } else if resp.clicked() && !self.list_only {
                            flip = Some((gi, it.rel.clone()));
                        }
                        if resp.hovered() {
                            resp.on_hover_text(full);
                        }
                    }
                }
            }
        });
        if let Some((gi, rel)) = flip
            && !self.toggle(gi, &rel)
        {
            want = Some(Want::Toast(tr("One copy of each group stays").into()));
        }
        want
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(dir: &Path, by: By) -> (Vec<Vec<String>>, u64) {
        let o = find(&Tree::Local(dir.to_path_buf()), by, 1, &mut |_| Ok(())).unwrap();
        assert!(!o.more);
        assert_eq!(o.skipped, 0);
        (o.groups.iter().map(|g| g.items.iter().map(|i| i.rel.clone()).collect()).collect(), o.scanned)
    }

    #[test]
    fn finds_duplicates_by_content_not_links() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::create_dir_all(dir.join(".Trash-1000/files")).unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let mut other = big.clone();
        other[150_000] ^= 1; // same size and edges, another middle
        fs::write(dir.join("a.bin"), &big).unwrap();
        fs::write(dir.join("sub/b.bin"), &big).unwrap();
        fs::write(dir.join("c.bin"), &other).unwrap();
        fs::write(dir.join(".Trash-1000/files/old.bin"), &big).unwrap();
        fs::hard_link(dir.join("a.bin"), dir.join("link.bin")).unwrap();
        std::os::unix::fs::symlink(dir.join("a.bin"), dir.join("sym.bin")).unwrap();
        fs::write(dir.join("x.txt"), "same").unwrap();
        fs::write(dir.join("sub/x.txt"), "same").unwrap();
        fs::write(dir.join("sub/y.txt"), "diff").unwrap();
        let (groups, scanned) = run(dir, By::Content);
        // a, b, c, link, x, sub/x, sub/y: the trash and the symbolic link are not looked at
        assert_eq!(scanned, 7);
        assert_eq!(groups.len(), 2, "{groups:?}");
        // the biggest waste first: the .bin pair (the hard link counted once)
        assert_eq!(groups[0].len(), 2);
        assert!(groups[0].contains(&"sub/b.bin".to_string()) && groups[0].iter().all(|p| p.ends_with(".bin")));
        assert_eq!(groups[1], ["sub/x.txt", "x.txt"]);
        // by name: same name and size, nothing read
        let (groups, _) = run(dir, By::Name);
        assert_eq!(groups, [["sub/x.txt", "x.txt"]]);
    }

    #[test]
    fn small_files_are_left_out_and_a_missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), "12345").unwrap();
        fs::write(dir.path().join("b"), "12345").unwrap();
        let o = find(&Tree::Local(dir.path().to_path_buf()), By::Content, 6, &mut |_| Ok(())).unwrap();
        assert!(o.groups.is_empty());
        assert_eq!(o.scanned, 2);
        assert!(find(&Tree::Local(dir.path().join("nope")), By::Content, 1, &mut |_| Ok(())).is_err());
    }

    #[test]
    fn names_that_are_not_utf8_are_skipped_and_counted() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let odd = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
        fs::write(dir.path().join(odd), "same").unwrap();
        fs::write(dir.path().join("cafe.txt"), "same").unwrap();
        let o = find(&Tree::Local(dir.path().to_path_buf()), By::Content, 1, &mut |_| Ok(())).unwrap();
        assert!(o.groups.is_empty(), "a lossy path is never offered for deletion");
        assert_eq!((o.scanned, o.skipped), (1, 1));
    }

    #[test]
    fn a_cancel_stops_the_search() {
        let dir = tempfile::tempdir().unwrap();
        let data = vec![7u8; 400_000];
        fs::write(dir.path().join("a"), &data).unwrap();
        fs::write(dir.path().join("b"), &data).unwrap();
        let r = find(&Tree::Local(dir.path().to_path_buf()), By::Content, 1, &mut |t| match t {
            Tick::Hash(..) => Err(io::Error::from(io::ErrorKind::Interrupted)),
            _ => Ok(()),
        });
        assert!(r.is_err());
    }

    #[test]
    fn the_guard_keeps_a_copy_of_each_group() {
        let f = |rel: &str, mtime| Found { rel: rel.into(), size: 10, mtime };
        let groups = vec![Group { size: 10, items: vec![f("a", 1), f("b", 2), f("c", 3)] }, Group { size: 10, items: vec![f("x", 1), f("y", 1)] }];
        let picked: HashSet<String> = ["a", "b", "x"].iter().map(|s| s.to_string()).collect();
        let mtimes: HashMap<&str, i64> = [("a", 1), ("b", 2), ("c", 3), ("x", 1), ("y", 1)].into_iter().collect();
        // all as found: a, b and x go
        let (mut go, refused) = guard(&groups, &picked, |rel| mtimes.get(rel).map(|&m| (10, m)));
        go.sort();
        assert_eq!((go, refused), (vec!["a".to_string(), "b".into(), "x".into()], 0));
        let now = |rel: &str| -> Option<(u64, i64)> {
            match rel {
                "a" => Some((10, 1)),
                "b" => Some((10, 99)), // changed since
                "c" => Some((10, 3)),
                "x" => Some((10, 1)),
                _ => None, // y is gone: the copy that was to stay
            }
        };
        let (mut go, refused) = guard(&groups, &picked, now);
        go.sort();
        assert_eq!(go, ["a"]);
        assert_eq!(refused, 2);
    }

    #[test]
    fn the_last_copy_of_a_group_cannot_be_ticked() {
        let mut d = Dupes::new(PathBuf::from("/x"));
        let f = |rel: &str| Found { rel: rel.into(), size: 1, mtime: 0 };
        d.result = Some(Outcome { groups: vec![Group { size: 1, items: vec![f("a"), f("b")] }], scanned: 2, skipped: 0, more: false });
        assert!(d.toggle(0, "a"));
        assert!(!d.toggle(0, "b"), "one copy stays");
        assert!(d.toggle(0, "a"));
        assert!(d.toggle(0, "b"));
        d.pick(Some(|a, b| a.mtime.cmp(&b.mtime)));
        assert_eq!(d.picked.len(), 1);
    }
}
