//! Space analysis: concentric rings of what takes room under a folder. The tree is read
//! by several threads, hard links counted once, other mounts and read-only btrfs
//! snapshots left out; tiny items are folded into "smaller items".

use crate::egui::{self, Align2, Color32, FontId, Pos2, Sense, Shape, Stroke, Vec2};
use crate::i18n::{tr, trf};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_secs(60);
const RINGS: usize = 5;

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub dir: bool,
    pub kids: Vec<Node>,
}

pub struct Space {
    pub root: PathBuf,
    pub tree: Option<Node>,
    rx: Option<Receiver<(Node, bool)>>,
    pub scanned: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    pub partial: bool,
    pub focus: Vec<String>,
    pub open: bool,
    started: Instant,
}

impl Space {
    pub fn start(root: PathBuf, ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let scanned = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (r, s, c, ctx2) = (root.clone(), scanned.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let dev = std::fs::metadata(&r).map(|m| m.dev()).unwrap_or(0);
            let seen = Arc::new(Mutex::new(HashSet::new()));
            let deadline = Instant::now() + BUDGET;
            let partial = Arc::new(AtomicBool::new(false));
            let node = scan_dir(&r, dev, &seen, &s, &c, deadline, &partial, 0);
            // folded here, not on the interface thread
            let _ = tx.send((fold(node), partial.load(Ordering::SeqCst)));
            ctx2.request_repaint();
        });
        Space { root, tree: None, rx: Some(rx), scanned, cancel, partial: false, focus: Vec::new(), open: true, started: Instant::now() }
    }

    pub fn poll(&mut self) {
        if let Some(rx) = &self.rx
            && let Ok((node, partial)) = rx.try_recv()
        {
            self.tree = Some(node);
            self.partial = partial;
            self.rx = None;
        }
    }

    pub fn loading(&self) -> bool {
        self.rx.is_some()
    }

    pub fn elapsed(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }
}

fn is_ro_snapshot(path: &Path, m: &std::fs::Metadata) -> bool {
    if m.ino() != 256 {
        return false;
    }
    // BTRFS_IOC_SUBVOL_GETFLAGS: read-only subvolumes are snapshots, counted already
    let Ok(f) = std::fs::File::open(path) else { return false };
    let mut flags: u64 = 0;
    // SAFETY: open descriptor, a u64 to fill
    let rc = unsafe { libc::ioctl(std::os::unix::io::AsRawFd::as_raw_fd(&f), 0x8008_9419u64 as _, &mut flags) };
    rc == 0 && flags & 2 != 0
}

#[allow(clippy::too_many_arguments)]
fn scan_dir(
    dir: &Path,
    dev: u64,
    seen: &Arc<Mutex<HashSet<(u64, u64)>>>,
    scanned: &Arc<AtomicU64>,
    cancel: &Arc<AtomicBool>,
    deadline: Instant,
    partial: &Arc<AtomicBool>,
    depth: usize,
) -> Node {
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
    let mut node = Node { name, path: dir.to_path_buf(), size: 0, dir: true, kids: Vec::new() };
    if cancel.load(Ordering::Relaxed) || Instant::now() > deadline {
        partial.store(true, Ordering::Relaxed);
        return node;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return node };
    let mut subdirs = Vec::new();
    for item in rd.flatten() {
        let Ok(m) = item.metadata() else { continue };
        scanned.fetch_add(1, Ordering::Relaxed);
        let p = item.path();
        if m.is_dir() {
            if m.dev() != dev || is_ro_snapshot(&p, &m) {
                continue;
            }
            subdirs.push(p);
        } else {
            if m.nlink() > 1 && !seen.lock().unwrap().insert((m.dev(), m.ino())) {
                continue;
            }
            let size = m.blocks() * 512;
            node.size += size;
            node.kids.push(Node { name: item.file_name().to_string_lossy().into_owned(), path: p, size, dir: false, kids: Vec::new() });
        }
    }
    // the first levels in parallel, the rest on this thread
    let kids: Vec<Node> = if depth < 2 && subdirs.len() > 1 {
        let results = Mutex::new(Vec::new());
        let queue = Mutex::new(subdirs);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    loop {
                        let next = queue.lock().unwrap().pop();
                        let Some(d) = next else { break };
                        let n = scan_dir(&d, dev, seen, scanned, cancel, deadline, partial, depth + 1);
                        results.lock().unwrap().push(n);
                    }
                });
            }
        });
        results.into_inner().unwrap()
    } else {
        subdirs.iter().map(|d| scan_dir(d, dev, seen, scanned, cancel, deadline, partial, depth + 1)).collect()
    };
    for k in kids {
        node.size += k.size;
        node.kids.push(k);
    }
    node
}

/// Sorted by size, the tiny items folded into one per folder.
fn fold(mut n: Node) -> Node {
    let total = n.size.max(1);
    n.kids.sort_by_key(|k| std::cmp::Reverse(k.size));
    let mut small = 0u64;
    let mut small_n = 0;
    let mut keep = Vec::new();
    for k in n.kids {
        if (k.size as f64) < total as f64 / 300.0 || keep.len() >= 60 {
            small += k.size;
            small_n += 1;
        } else {
            keep.push(fold(k));
        }
    }
    if small_n > 0 {
        keep.push(Node { name: trf("{} smaller items", &[&small_n]), path: PathBuf::new(), size: small, dir: false, kids: Vec::new() });
    }
    n.kids = keep;
    n
}

fn find<'a>(n: &'a Node, focus: &[String]) -> &'a Node {
    let mut cur = n;
    for f in focus {
        match cur.kids.iter().find(|k| &k.name == f && k.dir) {
            Some(k) => cur = k,
            None => break,
        }
    }
    cur
}

fn ring_color(i: usize, depth: usize, pal: &crate::theme::Palette) -> Color32 {
    let base = [pal.t_blue, pal.t_purple, pal.t_cyan, pal.t_green, pal.t_yellow, pal.t_red];
    let c = base[i % base.len()];
    crate::ui::mix(c, pal.surface, depth as f32 * 0.13)
}

pub enum SpaceAction {
    None,
    Open(PathBuf),
}

impl Space {
    pub fn draw(&mut self, ui: &mut egui::Ui, pal: &crate::theme::Palette) -> SpaceAction {
        let mut action = SpaceAction::None;
        if self.loading() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.label(trf("Reading… {} items, {} s", &[&crate::fsx::human_count(self.scanned.load(Ordering::Relaxed)), &format!("{:.0}", self.elapsed())]));
            });
            ui.ctx().request_repaint_after(Duration::from_millis(200));
            return action;
        }
        let Some(tree) = &self.tree else { return action };
        let node = find(tree, &self.focus);
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.focus.is_empty(), egui::Button::new(tr("⬆ Up"))).clicked() {
                self.focus.pop();
            }
            let shown = if self.focus.is_empty() { crate::fsx::tilde(&self.root) } else { crate::fsx::tilde(&node.path) };
            ui.label(egui::RichText::new(shown).strong());
            ui.label(egui::RichText::new(crate::fsx::human(node.size)).color(pal.t_yellow));
            if self.partial {
                ui.label(egui::RichText::new(tr("incomplete: stopped after a minute")).color(pal.warn));
            }
        });
        let avail = ui.available_size();
        let side = avail.x.min(avail.y - 30.0).max(200.0);
        let (resp, painter) = ui.allocate_painter(Vec2::new(avail.x, side), Sense::click());
        let c = Pos2::new(resp.rect.center().x, resp.rect.top() + side / 2.0);
        let r0 = side * 0.14;
        let step = (side / 2.0 - r0 - 6.0) / RINGS as f32;
        let hover = resp.hover_pos();
        let mut hovered: Option<(String, u64, PathBuf, bool)> = None;
        let total = node.size.max(1) as f64;
        // a ring per depth: (node, start angle, sweep, depth, color index)
        let mut stack: Vec<(&Node, f64, f64, usize, usize)> = Vec::new();
        let mut a = -std::f64::consts::FRAC_PI_2;
        for (i, k) in node.kids.iter().enumerate() {
            let sweep = k.size as f64 / total * std::f64::consts::TAU;
            stack.push((k, a, sweep, 0, i));
            a += sweep;
        }
        while let Some((n, start, sweep, depth, ci)) = stack.pop() {
            if sweep < 0.004 || depth >= RINGS {
                continue;
            }
            let ri = r0 + depth as f32 * step;
            let ro = ri + step - 1.5;
            let col = if n.path.as_os_str().is_empty() { pal.t_gray.gamma_multiply(0.5) } else { ring_color(ci, depth, pal) };
            let segs = ((sweep * 40.0) as usize).clamp(2, 160);
            let mut pts = Vec::with_capacity(segs * 2 + 2);
            for s in 0..=segs {
                let t = start + sweep * s as f64 / segs as f64;
                pts.push(Pos2::new(c.x + ro * t.cos() as f32, c.y + ro * t.sin() as f32));
            }
            for s in (0..=segs).rev() {
                let t = start + sweep * s as f64 / segs as f64;
                pts.push(Pos2::new(c.x + ri * t.cos() as f32, c.y + ri * t.sin() as f32));
            }
            let mut is_hover = false;
            if let Some(h) = hover {
                let d = h - c;
                let dist = d.length();
                let mut ang = (d.y as f64).atan2(d.x as f64);
                while ang < -std::f64::consts::FRAC_PI_2 {
                    ang += std::f64::consts::TAU;
                }
                if dist >= ri && dist <= ro && ang >= start && ang <= start + sweep {
                    is_hover = true;
                    hovered = Some((n.name.clone(), n.size, n.path.clone(), n.dir));
                }
            }
            let fill = if is_hover { col.gamma_multiply(1.3) } else { col };
            // a ring segment is not convex: one mesh of quads, no seams between them
            let m = segs + 1;
            let mut mesh = egui::Mesh::default();
            for s in 0..m {
                mesh.colored_vertex(pts[s], fill);
                mesh.colored_vertex(pts[2 * m - 1 - s], fill);
            }
            for s in 0..segs as u32 {
                let i = s * 2;
                mesh.add_triangle(i, i + 1, i + 2);
                mesh.add_triangle(i + 1, i + 3, i + 2);
            }
            painter.add(Shape::mesh(mesh));
            painter.add(Shape::closed_line(pts, Stroke::new(0.6, pal.surface)));
            let mut a2 = start;
            let sub_total = n.size.max(1) as f64;
            for k in &n.kids {
                let s2 = k.size as f64 / sub_total * sweep;
                stack.push((k, a2, s2, depth + 1, ci));
                a2 += s2;
            }
        }
        let (center_a, center_b) = match &hovered {
            Some((name, size, _, _)) => (name.clone(), format!("{} · {:.1}%", crate::fsx::human(*size), *size as f64 / total * 100.0)),
            None => (node.name.clone(), crate::fsx::human(node.size)),
        };
        painter.circle_filled(c, r0 - 2.0, pal.surface2);
        painter.text(
            c - Vec2::new(0.0, 8.0),
            Align2::CENTER_CENTER,
            crate::fsx::human(if let Some((_, s, _, _)) = &hovered { *s } else { node.size }),
            FontId::proportional(15.0),
            pal.text,
        );
        painter.text(
            c + Vec2::new(0.0, 12.0),
            Align2::CENTER_CENTER,
            if hovered.is_some() { format!("{:.1}%", hovered.as_ref().map(|h| h.1).unwrap_or(0) as f64 / total * 100.0) } else { String::new() },
            FontId::proportional(12.0),
            pal.subtle,
        );
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(center_a).strong());
            ui.label(egui::RichText::new(center_b).color(pal.subtle));
        });
        if resp.clicked()
            && let Some((_, _, path, dir)) = hovered
        {
            if dir {
                // focus on that folder: the names from the current node down to it
                if let Ok(rel) = path.strip_prefix(&node.path) {
                    for c in rel.components() {
                        self.focus.push(c.as_os_str().to_string_lossy().into_owned());
                    }
                }
            } else if !path.as_os_str().is_empty() {
                action = SpaceAction::Open(path);
            }
        }
        if resp.secondary_clicked() {
            self.focus.pop();
        }
        let _ = HashMap::<u8, u8>::new();
        action
    }
}
