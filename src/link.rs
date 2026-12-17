//! Linked panes, as Directory Opus's navigation lock: while a tab's lock is on, the other
//! pane follows the moves of the one used (into the same-named subfolder, up, back and
//! forward), and folder pairs (`~/dev/app` ↔ `/:nas/backup/app`) take it to the matching
//! place under the other side of a pair. Folders on servers are written `/:<conn id>/…`.

use crate::app::{App, BgDone};
use crate::config::FolderPair;
use crate::i18n::{tr, trf};
use crate::pane::{Loc, Step};
use std::path::{Path, PathBuf};

/// A folder as where it lives (None on this computer, the connection's id on a server)
/// and the names from its root down.
fn parts(p: &Path) -> Option<(Option<String>, Vec<String>)> {
    if let Some((id, names)) = crate::vfs::split(p) {
        return Some((Some(id), names));
    }
    if crate::vfs::is_remote(p) || !p.is_absolute() {
        return None;
    }
    let names = p
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    Some((None, names))
}

fn build(root: &Option<String>, names: &[String]) -> PathBuf {
    match root {
        Some(id) => crate::conns::join(id, names),
        None => {
            let mut p = PathBuf::from("/");
            p.extend(names);
            p
        }
    }
}

/// The move from `from` to `to` as levels up and then names down; None when the two
/// share nothing but the root (another server, an unrelated folder).
pub fn relative(from: &Path, to: &Path) -> Option<(usize, Vec<String>)> {
    let (ra, a) = parts(from)?;
    let (rb, b) = parts(to)?;
    if ra != rb {
        return None;
    }
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if common == 0 && !a.is_empty() && !b.is_empty() {
        return None;
    }
    Some((a.len() - common, b[common..].to_vec()))
}

/// Where `other` goes for the same move: `ups` levels up, then into `downs`. None when it
/// cannot go up that far.
pub fn mirror(other: &Path, ups: usize, downs: &[String]) -> Option<PathBuf> {
    let (root, mut names) = parts(other)?;
    if ups > names.len() {
        return None;
    }
    names.truncate(names.len() - ups);
    names.extend(downs.iter().cloned());
    Some(build(&root, &names))
}

/// `dir` under `base` (or `base` itself): the names below it.
fn under(base: &Path, dir: &Path) -> Option<(Vec<String>, usize)> {
    let (rb, b) = parts(base)?;
    let (rd, d) = parts(dir)?;
    (rb == rd && d.len() >= b.len() && d[..b.len()] == b[..]).then(|| (d[b.len()..].to_vec(), b.len()))
}

/// The folder paired with `dir`: the same place under the other side of the pair `dir` is
/// under. The deepest side wins when pairs nest.
pub fn paired(pairs: &[FolderPair], dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(usize, PathBuf)> = None;
    for pair in pairs {
        let (l, r) = (pair_path(&pair.left), pair_path(&pair.right));
        for (from, to) in [(&l, &r), (&r, &l)] {
            if let Some((rest, depth)) = under(from, dir)
                && best.as_ref().is_none_or(|(d, _)| depth > *d)
                && let Some((root, mut names)) = parts(to)
            {
                names.extend(rest);
                best = Some((depth, build(&root, &names)));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// A side of a pair as written in the settings: a path, `~/…`, or a server's address.
pub fn pair_path(text: &str) -> PathBuf {
    let t = text.trim();
    match crate::vfs::resolve_address(t) {
        Some(Ok(p)) => p,
        _ => crate::fsx::expand_tilde(t),
    }
}

/// A folder as the settings write it: `~/…` here, the address on a server.
pub fn pair_text(p: &Path) -> String {
    if crate::vfs::is_remote(p) { crate::vfs::display(p) } else { crate::fsx::tilde(p) }
}

/// The folder exists (also inside an archive or on a server). Blocking: on a thread.
pub fn is_folder(p: &Path) -> bool {
    if let Some((_, inner)) = crate::arcfs::locate(p) {
        return inner.is_empty() || crate::arcfs::stat(p).is_some_and(|e| e.is_dir_like());
    }
    if crate::vfs::is_remote(p) {
        return crate::vfs::stat(p).is_ok_and(|e| e.is_dir_like());
    }
    p.is_dir()
}

/// The answer of the thread that looked for the folder a pane is to go to.
pub struct Follow {
    tab: u64,
    side: usize,
    /// where the pane was when asked: moved since, it stays
    at: PathBuf,
    to: PathBuf,
    found: bool,
    /// the lock's move it follows; None for "Open the paired folder"
    step: Option<Step>,
}

impl App {
    /// The navigation lock of the tab on or off (Ctrl+Shift+L).
    pub fn toggle_lock(&mut self) {
        if self.tab().panes.len() < 2 {
            self.toast(tr("The navigation lock links the two panes: open the second one first (F3)"), false);
            return;
        }
        let t = self.tab_mut();
        t.lock = !t.lock;
        t.in_step = (0, 0);
        for p in &mut t.panes {
            p.notice = None;
        }
        let on = t.lock;
        self.toast(if on { tr("Navigation lock on: the other pane follows") } else { tr("Navigation lock off") }, false);
    }

    /// The folder paired with the one `side` shows, where the other pane is not already.
    pub fn pair_offer(&self, tab: usize, side: usize) -> Option<PathBuf> {
        let t = self.tabs.get(tab)?;
        if t.panes.len() != 2 || self.cfg.folder_pairs.is_empty() {
            return None;
        }
        let to = paired(&self.cfg.folder_pairs, t.panes.get(side)?.dir()?)?;
        (t.panes[1 - side].dir() != Some(to.as_path())).then_some(to)
    }

    /// The other pane to the folder paired with the one `side` shows.
    pub fn open_paired(&mut self, tab: usize, side: usize) {
        let Some(to) = self.pair_offer(tab, side) else { return };
        let other = 1 - side;
        if let Some(at) = self.tabs[tab].panes[other].dir().map(Path::to_path_buf) {
            self.look_for(tab, other, at, to, None);
        } else {
            let ctx = self.ctx.clone();
            let p = &mut self.tabs[tab].panes[other];
            p.go(Loc::Dir(to), &ctx);
            p.moved = None;
        }
    }

    /// After the frame: the moves of the panes of locked tabs, followed by the other pane.
    pub fn follow_moves(&mut self) {
        for t in 0..self.tabs.len() {
            for side in 0..self.tabs[t].panes.len() {
                let Some((step, from)) = self.tabs[t].panes[side].moved.take() else { continue };
                if self.tabs[t].lock && self.tabs[t].panes.len() == 2 {
                    self.follow(t, side, step, from);
                }
            }
        }
    }

    fn follow(&mut self, t: usize, side: usize, step: Step, from: Loc) {
        let ctx = self.ctx.clone();
        let other = 1 - side;
        let tab = &mut self.tabs[t];
        // back and forward walk the other pane's own history while the two are in step
        match step {
            Step::Back if tab.in_step.0 > 0 => {
                tab.panes[other].go_back(&ctx);
                tab.panes[other].moved = None;
                tab.in_step = (tab.in_step.0 - 1, tab.in_step.1 + 1);
                return;
            }
            Step::Forward if tab.in_step.1 > 0 => {
                tab.panes[other].go_forward(&ctx);
                tab.panes[other].moved = None;
                tab.in_step = (tab.in_step.0 + 1, tab.in_step.1 - 1);
                return;
            }
            Step::Go => tab.in_step.1 = 0,
            _ => {}
        }
        // the trash, the recent files: nothing to follow
        let (Some(from), Some(to), Some(at)) = (from.path(), tab.panes[side].dir(), tab.panes[other].dir()) else { return };
        let (to, at) = (to.to_path_buf(), at.to_path_buf());
        // a folder pair first, then the same move
        let target = paired(&self.cfg.folder_pairs, &to).or_else(|| relative(from, &to).and_then(|(ups, downs)| mirror(&at, ups, &downs)));
        match target {
            Some(target) if target == at => {}
            Some(target) => self.look_for(t, other, at, target, Some(step)),
            None => {
                let tab = &mut self.tabs[t];
                tab.in_step = (0, 0);
                tab.panes[other].notice = Some(not_here(&to));
            }
        }
    }

    /// Whether `to` exists is asked on a thread (a server, a slow drive); `followed` goes.
    fn look_for(&mut self, t: usize, side: usize, at: PathBuf, to: PathBuf, step: Option<Step>) {
        let tab = self.tabs[t].id;
        self.in_background(move || {
            let found = is_folder(&to);
            vec![BgDone::Follow(Follow { tab, side, at, to, found, step })]
        });
    }

    pub fn followed(&mut self, f: Follow) {
        let ctx = self.ctx.clone();
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == f.tab) else { return };
        if f.side >= tab.panes.len() || tab.panes[f.side].dir() != Some(f.at.as_path()) {
            return;
        }
        if !f.found {
            tab.in_step = (0, 0);
            tab.panes[f.side].notice = Some(not_here(&f.to));
            return;
        }
        let p = &mut tab.panes[f.side];
        p.go(Loc::Dir(f.to), &ctx);
        p.moved = None;
        // a step back leaves the two histories apart; one ahead keeps them in step
        tab.in_step = match f.step {
            Some(Step::Go | Step::Forward) => (tab.in_step.0 + 1, tab.in_step.1),
            Some(Step::Back) => tab.in_step,
            None => (0, 0),
        };
    }
}

/// The notice of a pane that could not follow.
fn not_here(to: &Path) -> String {
    let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| crate::vfs::display(to));
    trf("Not followed: no “{}” here", &[&name])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }
    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn moves_are_relative() {
        assert_eq!(relative(&p("/a/b"), &p("/a/b/c/d")), Some((0, names(&["c", "d"]))));
        assert_eq!(relative(&p("/a/b/c"), &p("/a")), Some((2, vec![])));
        assert_eq!(relative(&p("/a/b/x"), &p("/a/b/y")), Some((1, names(&["y"]))));
        assert_eq!(relative(&p("/"), &p("/home")), Some((0, names(&["home"]))));
        assert_eq!(relative(&p("/home"), &p("/")), Some((1, vec![])));
        // nothing in common but the root, or another server: not followed
        assert_eq!(relative(&p("/home/u"), &p("/mnt/x")), None);
        assert_eq!(relative(&p("/:nas/a"), &p("/:box/a/b")), None);
        assert_eq!(relative(&p("/home/u"), &p("/:nas/home/u")), None);
        assert_eq!(relative(&p("/:nas/a"), &p("/:nas/a/b")), Some((0, names(&["b"]))));
        assert_eq!(relative(&p("/:nas"), &p("/:nas/a")), Some((0, names(&["a"]))));
    }

    #[test]
    fn the_other_pane_mirrors_the_move() {
        let (u, d) = relative(&p("/home/u/dev/app"), &p("/home/u/dev/app/src")).unwrap();
        assert_eq!(mirror(&p("/:nas/backup/app"), u, &d), Some(p("/:nas/backup/app/src")));
        let (u, d) = relative(&p("/home/u/dev/app/src"), &p("/home/u/dev/app")).unwrap();
        assert_eq!(mirror(&p("/:nas/backup/app/src"), u, &d), Some(p("/:nas/backup/app")));
        assert_eq!(mirror(&p("/:nas/backup"), 1, &[]), Some(p("/:nas")));
        assert_eq!(mirror(&p("/srv/x"), 1, &names(&["y"])), Some(p("/srv/y")));
        assert_eq!(mirror(&p("/srv"), 1, &[]), Some(p("/")));
        // above the root: nowhere to go
        assert_eq!(mirror(&p("/srv"), 2, &[]), None);
        assert_eq!(mirror(&p("/:nas"), 1, &[]), None);
    }

    #[test]
    fn pairs_match_both_ways_and_the_deepest_wins() {
        let pairs = vec![
            FolderPair { left: "/home/u/dev/app".into(), right: "/:nas/backup/app".into() },
            FolderPair { left: "/home/u/dev/app/docs".into(), right: "/srv/docs".into() },
        ];
        assert_eq!(paired(&pairs, &p("/home/u/dev/app")), Some(p("/:nas/backup/app")));
        assert_eq!(paired(&pairs, &p("/home/u/dev/app/src/ui")), Some(p("/:nas/backup/app/src/ui")));
        assert_eq!(paired(&pairs, &p("/:nas/backup/app/src")), Some(p("/home/u/dev/app/src")));
        assert_eq!(paired(&pairs, &p("/home/u/dev/app/docs/a")), Some(p("/srv/docs/a")));
        assert_eq!(paired(&pairs, &p("/srv/docs")), Some(p("/home/u/dev/app/docs")));
        // a name that only starts the same is no match, nor is a folder above the pair
        assert_eq!(paired(&pairs, &p("/home/u/dev/application")), None);
        assert_eq!(paired(&pairs, &p("/home/u/dev")), None);
        assert_eq!(paired(&pairs, &p("/:box/backup/app")), None);
    }

    #[test]
    fn pair_sides_take_a_tilde() {
        let home = crate::fsx::home();
        assert_eq!(pair_path("~/dev/app"), home.join("dev/app"));
        assert_eq!(pair_path(" /:nas/x "), p("/:nas/x"));
        assert_eq!(pair_text(&home.join("dev")), "~/dev");
    }
}
