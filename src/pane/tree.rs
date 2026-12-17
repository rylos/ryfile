//! Folders opened in place in the list view (rynas's "Expandable folders"): an arrow
//! before a folder's name shows its items right under it, one level further in, sorted
//! like the folder's own; → opens, ← closes. The items are read on a thread (`fsx::list`,
//! which lists a server's folders too) and read again with the folder. Also the sizes of
//! folders, computed on demand ("Compute folder sizes").

use super::*;

/// The levels a row is moved in at most; deeper ones share the last.
pub(super) const MAX_INDENT: usize = 6;

pub(crate) struct TreeMsg {
    generation: u64,
    path: PathBuf,
    result: Result<Vec<Entry>, String>,
}

impl Pane {
    /// Whether folders open in place: the setting, in the list view of a plain folder.
    pub fn tree_on(&self, cfg: &Config) -> bool {
        // a grouped list is a flat one
        cfg.expand_folders
            && self.view == ViewMode::List
            && self.group == crate::config::GroupBy::None
            && self.search.is_none()
            && !self.flat
            && matches!(self.loc, Loc::Dir(_))
    }

    /// A folder (or a link to one) that opens in place.
    pub fn can_open(&self, e: &Entry, cfg: &Config) -> bool {
        self.tree_on(cfg) && e.is_dir_like() && e.trash.is_none()
    }

    /// How far in the row `vis` is: 0 for the folder's own items.
    pub fn depth_of(&self, vis: usize) -> usize {
        self.visible.get(vis).and_then(|&i| self.depth.get(i)).copied().unwrap_or(0) as usize
    }

    /// The rows with the opened folders' items under them; a filter keeps a folder when
    /// it, or something inside it, matches. The items are appended to `entries`.
    pub(super) fn tree_rows(&mut self, cfg: &Config, filter: &crate::fayt::Matcher) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.top_len);
        for i in 0..self.top_len {
            let e = &self.entries[i];
            if (cfg.show_hidden || !e.hidden()) && self.only.as_ref().is_none_or(|f| f(&e.name, e.is_dir_like())) {
                self.tree_walk(i, 0, &mut out, cfg, filter);
            }
        }
        out
    }

    fn tree_walk(&mut self, idx: usize, depth: u16, out: &mut Vec<usize>, cfg: &Config, filter: &crate::fayt::Matcher) {
        let start = out.len();
        out.push(idx);
        let e = &self.entries[idx];
        if e.is_dir_like()
            && let Some(Some(kids)) = self.tree.get(&e.path)
        {
            let only = self.only.clone();
            let mut kids: Vec<Entry> =
                kids.iter().filter(|k| (cfg.show_hidden || !k.hidden()) && only.as_ref().is_none_or(|f| f(&k.name, k.is_dir_like()))).cloned().collect();
            self.sort_entries(&mut kids, cfg);
            for k in kids {
                let j = self.entries.len();
                self.entries.push(k);
                self.depth.push(depth + 1);
                self.tree_walk(j, depth + 1, out, cfg, filter);
            }
        }
        if !filter.is_all() && out.len() == start + 1 && !filter.matches_entry(&self.entries[idx]) {
            out.truncate(start);
        }
    }

    /// Opens (`Some(true)`), closes (`Some(false)`) or toggles a folder in place.
    pub fn toggle_open(&mut self, path: &Path, on: Option<bool>, cfg: &Config, ctx: &egui::Context) {
        let open = self.tree.contains_key(path);
        if !on.unwrap_or(!open) {
            if !open {
                return;
            }
            // closed with everything under it: the cursor inside goes to the folder
            let cur = self.cursor_entry().map(|e| e.path.clone());
            let gone: Vec<PathBuf> = self.tree.keys().filter(|p| p.starts_with(path)).cloned().collect();
            for p in &gone {
                self.tree.remove(p);
                if let Some(w) = &mut self.watcher {
                    let _ = w.unwatch(p);
                }
            }
            self.restore_cursor = match cur {
                Some(c) if c.starts_with(path) => Some(path.to_path_buf()),
                c => c,
            };
            self.refresh(cfg);
            return;
        }
        if open {
            return;
        }
        self.tree.insert(path.to_path_buf(), None);
        self.load_tree(path.to_path_buf(), ctx);
        // a change inside reloads the pane as one in the folder itself does
        if !crate::vfs::is_remote(path)
            && let Some(w) = &mut self.watcher
        {
            let _ = w.watch(path, notify::RecursiveMode::NonRecursive);
        }
    }

    fn load_tree(&self, path: PathBuf, ctx: &egui::Context) {
        let tx = self.tree_tx.clone();
        let generation = self.tree_gen;
        let c = ctx.clone();
        std::thread::spawn(move || {
            let l = fsx::list(&path);
            let result = match l.error {
                Some(e) => Err(e),
                None => Ok(l.entries),
            };
            if tx.send(TreeMsg { generation, path, result }).is_ok() {
                c.request_repaint();
            }
        });
    }

    /// Every opened folder read again (with the pane); one that is gone closes.
    pub(super) fn reload_tree(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = self.tree.keys().cloned().collect();
        for p in paths {
            self.load_tree(p, ctx);
        }
    }

    /// Takes in the folders read; whether the rows change.
    pub(super) fn poll_tree(&mut self) -> bool {
        let mut changed = false;
        while let Ok(m) = self.tree_rx.try_recv() {
            if m.generation != self.tree_gen || !self.tree.contains_key(&m.path) {
                continue;
            }
            match m.result {
                Ok(v) => {
                    self.tree.insert(m.path, Some(v));
                }
                Err(e) => {
                    // a folder opened just now tells why; one gone since closes quietly
                    if matches!(self.tree.get(&m.path), Some(None)) {
                        self.error = Some(format!("{}: {e}", m.path.file_name().unwrap_or_default().to_string_lossy()));
                    }
                    self.tree.retain(|p, _| !p.starts_with(&m.path));
                }
            }
            changed = true;
        }
        changed
    }

    /// Right: opens the folder, or goes into it; left: closes it, or goes to the one it is
    /// in. False when the key has nothing to do here.
    pub fn tree_key(&mut self, right: bool, cfg: &Config, ctx: &egui::Context) -> bool {
        if !self.tree_on(cfg) {
            return false;
        }
        let Some(e) = self.cursor_entry().cloned() else { return false };
        if right {
            if !self.can_open(&e, cfg) {
                return false;
            }
            match self.tree.get(&e.path) {
                None => self.toggle_open(&e.path, Some(true), cfg, ctx),
                Some(Some(_)) if self.depth_of(self.cursor + 1) > self.depth_of(self.cursor) => {
                    let c = self.cursor as isize + 1;
                    self.move_cursor(c, false);
                }
                _ => {}
            }
            return true;
        }
        if self.tree.contains_key(&e.path) {
            self.toggle_open(&e.path, Some(false), cfg, ctx);
            return true;
        }
        if self.depth_of(self.cursor) == 0 {
            return false;
        }
        if let Some(parent) = e.path.parent()
            && let Some(i) = self.visible.iter().position(|&i| self.entries[i].path == parent)
        {
            self.move_cursor(i as isize, false);
        }
        true
    }

    /// After a rename: the opened folders under the old path follow it.
    pub fn renamed(&mut self, from: &Path, to: &Path) {
        if !self.tree.keys().any(|p| p.starts_with(from)) {
            return;
        }
        let old = std::mem::take(&mut self.tree);
        self.tree = old.into_iter().map(|(p, v)| (p.strip_prefix(from).map(|rest| to.join(rest)).unwrap_or(p), v)).collect();
    }

    /// Whether the row has an arrow: a folder that opens in place and is not empty (once
    /// counted; until then it has one, as Dolphin).
    fn has_arrow(&mut self, vis: usize, cfg: &Config) -> bool {
        let Some(e) = self.entry_at(vis) else { return false };
        if !self.can_open(e, cfg) {
            return false;
        }
        if self.tree.contains_key(&e.path) {
            return true;
        }
        let path = e.path.clone();
        let arrow = self.kids.get(&path).is_none_or(|&(shown, hidden)| shown || cfg.show_hidden && hidden);
        if self.kids_asked.insert(path.clone()) {
            self.kids_queue.push(path);
        }
        arrow
    }

    /// The lines that join the items of a folder, as Dolphin's: one down each level that
    /// goes on below the row, and a tick to the row's own icon; they leave room for the arrow.
    fn paint_branch(&self, ui: &egui::Ui, row: Rect, vis: usize, arrow: bool, pal: &Palette) {
        let own = self.depth_of(vis).min(MAX_INDENT);
        let below = self.branches.get(vis).copied().unwrap_or(0);
        let stroke = Stroke::new(1.0, pal.border_strong.gamma_multiply(0.6));
        let p = ui.painter();
        // on to the next row, over the gap between the two
        let (top, mid, bottom) = (row.top(), row.center().y, row.bottom() + ui.spacing().item_spacing.y);
        for level in 0..own {
            if below & (1 << level) != 0 {
                p.vline(branch_x(row, level), top..=bottom, stroke);
            }
        }
        let x = branch_x(row, own);
        let gap = if arrow { 6.0 } else { 0.0 };
        if vis > 0 {
            p.vline(x, top..=mid - gap, stroke);
        }
        if below & (1 << own) != 0 {
            p.vline(x, mid + gap..=bottom, stroke);
        }
        p.hline(x + gap.min(3.0)..=x + 8.0, mid, stroke);
    }

    /// The lines of the tree and the arrow before a folder's name (list view); the folder
    /// when the arrow was clicked.
    pub(super) fn twisty(&mut self, ui: &mut egui::Ui, row: Rect, vis: usize, dc: &DrawCtx) -> Option<PathBuf> {
        let arrow = self.has_arrow(vis, dc.cfg);
        self.paint_branch(ui, row, vis, arrow, dc.pal);
        if !arrow {
            return None;
        }
        let e = self.entry_at(vis)?;
        let r = Rect::from_center_size(Pos2::new(branch_x(row, self.depth_of(vis).min(MAX_INDENT)), row.center().y), Vec2::splat(16.0));
        let resp = ui.interact(r, ui.scope_id().with(("twisty", &e.path)), Sense::click());
        let state = self.tree.get(&e.path);
        let pal = dc.pal;
        if resp.hovered() {
            ui.painter().rect_filled(r, CornerRadius::same(4), pal.surface3);
        }
        let mut color = if resp.hovered() { pal.text } else { pal.subtle };
        if matches!(state, Some(None)) {
            color = color.gamma_multiply(0.45);
        }
        crate::lineicons::paint_turned(ui.painter(), r.center(), 12.0, "chev", color, if state.is_some() { std::f32::consts::FRAC_PI_2 } else { 0.0 });
        let path = e.path.clone();
        let clicked = resp.clicked();
        resp.on_hover_text(if state.is_some() { tr("Collapse") } else { tr("Expand") });
        clicked.then_some(path)
    }

    /// Counts the folders that showed an arrow since the last call, on one thread; takes in
    /// what was counted.
    pub(super) fn poll_kids(&mut self, ctx: &egui::Context) {
        let mut changed = false;
        while let Ok((generation, path, k)) = self.kids_rx.try_recv() {
            if generation == self.kids_gen && self.kids.insert(path, k) != Some(k) {
                changed = true;
            }
        }
        if changed {
            ctx.request_repaint();
        }
        if self.kids_queue.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.kids_queue);
        let (tx, generation, c, only) = (self.kids_tx.clone(), self.kids_gen, ctx.clone(), self.only.clone());
        std::thread::spawn(move || {
            for p in batch {
                let Some(k) = kids_of(&p, only.as_ref()) else { continue };
                if tx.send((generation, p, k)).is_err() {
                    return;
                }
                c.request_repaint();
            }
        });
    }

    // ---- folder sizes ----

    /// Computes the sizes of the folders among `paths` on three threads; each shows in the
    /// Size column as it comes.
    pub fn compute_sizes(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) -> usize {
        let dirs: Vec<PathBuf> = paths.into_iter().filter(|p| self.entries.iter().any(|e| &e.path == p && e.is_dir_like() && e.trash.is_none())).collect();
        if dirs.is_empty() {
            return 0;
        }
        let n = dirs.len();
        self.sizes_cancel.store(true, Ordering::SeqCst);
        let cancel = Arc::new(AtomicBool::new(false));
        self.sizes_cancel = cancel.clone();
        let (tx, rx) = channel();
        self.sizes_rx = Some(rx);
        let queue = Arc::new(std::sync::Mutex::new(dirs));
        for _ in 0..3 {
            let (queue, tx, cancel, c) = (queue.clone(), tx.clone(), cancel.clone(), ctx.clone());
            std::thread::spawn(move || {
                loop {
                    let next = queue.lock().ok().and_then(|mut q| q.pop());
                    let Some(dir) = next else { break };
                    let (bytes, partial) = du(&dir, &cancel);
                    if cancel.load(Ordering::SeqCst) || tx.send((dir, bytes, partial)).is_err() {
                        break;
                    }
                    c.request_repaint();
                }
            });
        }
        n
    }

    /// Takes in the sizes computed; whether the rows have to be sorted again.
    pub(super) fn poll_sizes(&mut self) -> bool {
        let Some(rx) = &self.sizes_rx else { return false };
        let mut any = false;
        while let Ok((p, bytes, partial)) = rx.try_recv() {
            self.dir_sizes.insert(p, (bytes, partial));
            any = true;
        }
        any && self.sort == SortKey::Size
    }
}

/// Where the arrows and the line of a level are.
fn branch_x(row: Rect, level: usize) -> f32 {
    row.left() + 17.0 + level as f32 * 16.0
}

/// For each row, given how far in they are, the levels that go on below it: bit `n` is set
/// when the item it is in at level `n` (itself, at its own) has another one after it.
pub(super) fn branches_of(depths: impl DoubleEndedIterator<Item = u16>) -> Vec<u8> {
    let mut below = 0u8;
    let mut out: Vec<u8> = depths
        .rev()
        .map(|d| {
            let own = 1u8 << (d as usize).min(MAX_INDENT);
            // what is further in below this row belongs to it, or to a row after it
            let row = below & (own | (own - 1));
            below = row | own;
            row
        })
        .collect();
    out.reverse();
    out
}

/// The bytes of the files under `dir` (links not followed), and whether some of it could
/// not be read.
fn du(dir: &Path, cancel: &AtomicBool) -> (u64, bool) {
    let mut bytes = 0u64;
    let mut partial = false;
    let mut stack = vec![dir.to_path_buf()];
    let remote = crate::vfs::is_remote(dir);
    while let Some(d) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return (bytes, true);
        }
        if remote {
            let l = crate::vfs::list(&d);
            partial |= l.error.is_some();
            for e in l.entries {
                if e.kind == fsx::Kind::Dir {
                    stack.push(e.path);
                } else {
                    bytes += e.size;
                }
            }
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&d) else {
            partial = true;
            continue;
        };
        for item in rd.flatten() {
            match item.metadata() {
                Ok(m) if m.is_dir() => stack.push(item.path()),
                Ok(m) => bytes += m.len(),
                Err(_) => partial = true,
            }
        }
    }
    (bytes, partial)
}

/// Whether a folder holds something not hidden, and something hidden, of what `only` lets
/// through (a file chooser's filter): locally the first names of the folder (it stops at the
/// first one not hidden that is shown), on a server its listing. None when it cannot be read:
/// the arrow stays.
fn kids_of(dir: &Path, only: Option<&crate::pane::Only>) -> Option<(bool, bool)> {
    let hidden = |n: &str| n.starts_with('.');
    let shows = |n: &str, is_dir: bool| only.is_none_or(|f| f(n, is_dir));
    if crate::vfs::is_remote(dir) {
        let l = fsx::list(dir);
        if l.error.is_some() {
            return None;
        }
        let shown = |e: &&fsx::Entry| shows(&e.name, e.is_dir_like());
        return Some((l.entries.iter().filter(shown).any(|e| !hidden(&e.name)), l.entries.iter().filter(shown).any(|e| hidden(&e.name))));
    }
    let mut seen_hidden = false;
    for d in std::fs::read_dir(dir).ok()?.flatten() {
        let name = d.file_name().to_string_lossy().into_owned();
        if only.is_some() {
            // a link to a folder counts as a folder
            let is_dir = d.file_type().is_ok_and(|t| t.is_dir() || t.is_symlink() && d.path().is_dir());
            if !shows(&name, is_dir) {
                continue;
            }
        }
        if hidden(&name) {
            seen_hidden = true;
        } else {
            return Some((true, seen_hidden));
        }
    }
    Some((false, seen_hidden))
}

#[cfg(test)]
mod tests {
    use super::kids_of;
    use std::sync::Arc;

    #[test]
    fn arrow_follows_the_filter() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.pdf"), b"").unwrap();
        std::fs::write(d.path().join(".h.html"), b"").unwrap();
        // something to show (the hidden one may or may not be seen first: it stops there)
        assert_eq!(kids_of(d.path(), None).map(|k| k.0), Some(true));
        // a chooser asking for web pages: only the hidden page is left
        let html: crate::pane::Only = Arc::new(|n: &str, dir: bool| dir || n.ends_with(".html"));
        assert_eq!(kids_of(d.path(), Some(&html)), Some((false, true)));
        // a folder inside is always something to open
        std::fs::create_dir(d.path().join("sub")).unwrap();
        assert_eq!(kids_of(d.path(), Some(&html)).map(|k| k.0), Some(true));
    }

    #[test]
    fn branches_follow_the_siblings() {
        // a / b (b1 (b1x), b2) / c
        assert_eq!(super::branches_of([0, 0, 1, 2, 1, 0].into_iter()), [0b1, 0b1, 0b11, 0b11, 0b1, 0b0]);
        // the last folder open: nothing goes on at the first level
        assert_eq!(super::branches_of([0, 1, 1].into_iter()), [0b0, 0b10, 0b0]);
        // deeper than the indent: no overflow, the last level shared
        assert_eq!(super::branches_of([0, 1, 2, 3, 4, 5, 6, 7, 40].into_iter())[6..], [64, 64, 0]);
        assert!(super::branches_of([].into_iter()).is_empty());
    }
}
