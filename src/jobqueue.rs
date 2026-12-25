//! Which transfers run and which wait: a job waits for those before it that use the same
//! disk, server or USB drive, so that two copies do not slow each other down; jobs with
//! nothing in common run together. The order can be changed and a job started at once, but
//! never before what it needs: a copy of what another job is still writing, or the removal
//! of what one still reads, waits for it whatever the disks. A job that is paused, or waits
//! for an answer, leaves its disks to the others; it goes on at once when told to.

use crate::jobs::{Op, Spec};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long a job that has not found out what it uses (a mount that does not answer) holds
/// back those after it.
const UNKNOWN_HOLDS: Duration = Duration::from_secs(2);

struct Item {
    id: u64,
    /// the disks and servers it uses; none until they are known
    keys: Option<Vec<String>>,
    uses: Uses,
    /// the jobs before it that it needs finished ([`Uses::needs`])
    after: HashSet<u64>,
    since: Instant,
    /// started by hand: waits for no disk
    now: bool,
    /// paused or waiting for an answer: its disks are free
    idle: bool,
}

/// What a job reads, takes away and writes.
#[derive(Default)]
pub struct Uses {
    sources: BTreeSet<PathBuf>,
    /// it takes its sources away
    removes: bool,
    outs: BTreeSet<PathBuf>,
    /// it writes in this folder, under names not known yet
    into: Vec<PathBuf>,
    /// the `outs` that are there already, on this computer: it writes over them
    replaces: BTreeSet<PathBuf>,
}

/// A folder with its links followed, one that is not there yet (or its end) included.
fn real_dir(d: &Path) -> PathBuf {
    for a in d.ancestors() {
        if let Ok(r) = std::fs::canonicalize(a) {
            return r.join(d.strip_prefix(a).unwrap_or(Path::new("")));
        }
    }
    d.to_path_buf()
}

/// Whether something of `set` is `p`, or lies in it. Paths sort with what they hold right
/// after them.
fn holds(p: &Path, set: &BTreeSet<PathBuf>) -> bool {
    set.range::<Path, _>((std::ops::Bound::Included(p), std::ops::Bound::Unbounded)).next().is_some_and(|x| x.starts_with(p))
}

/// Whether a path of one set is the same as one of the other, holds it or lies in it.
fn meet(a: &BTreeSet<PathBuf>, b: &BTreeSet<PathBuf>) -> bool {
    a.iter().any(|p| holds(p, b)) || b.iter().any(|p| holds(p, a))
}

impl Uses {
    /// `targets`: where each item goes, when that is not its name below the destination.
    fn of(spec: &Spec, targets: Option<&HashMap<PathBuf, PathBuf>>) -> Uses {
        let mut u =
            Uses { sources: spec.sources.iter().cloned().collect(), removes: matches!(spec.op, Op::Move | Op::Trash | Op::Delete), ..Default::default() };
        let name = |s: &Path| s.file_name().map(|n| spec.dest.join(n));
        match &spec.op {
            Op::Trash | Op::Delete => {}
            Op::Copy | Op::Move => {
                for s in &spec.sources {
                    if let Some(t) = targets.and_then(|t| t.get(s)) {
                        u.outs.insert(t.clone());
                    } else if s.parent() == Some(spec.dest.as_path()) {
                        // a copy next to the original: "name (2)"
                        u.into = vec![spec.dest.clone()];
                    } else {
                        u.outs.extend(name(s));
                    }
                }
            }
            Op::Sync { base, .. } => u.outs.extend(spec.sources.iter().filter_map(|s| s.strip_prefix(base).ok()).map(|r| spec.dest.join(r))),
            Op::Compress { name, .. } => u.outs.extend([spec.dest.join(name)]),
            Op::Extract { into_folder: true } => {
                u.outs.extend(spec.sources.iter().filter_map(|s| Some(spec.dest.join(crate::archive::stem(&s.file_name()?.to_string_lossy())))))
            }
            Op::Extract { .. } => u.into = vec![spec.dest.clone()],
            Op::ExtractMembers => u.outs.extend(spec.sources.iter().filter_map(|s| name(s))),
        }
        u
    }

    /// The same places with the links in the folders above them followed: two paths may
    /// lead to one place. A link at the end is an item itself.
    pub fn real(spec: &Spec, targets: Option<&HashMap<PathBuf, PathBuf>>) -> Uses {
        let u = Uses::of(spec, targets);
        // most items share their folder
        let mut seen: HashMap<PathBuf, PathBuf> = HashMap::new();
        let mut real = |p: &PathBuf| match (p.parent(), p.file_name()) {
            (Some(d), Some(n)) if crate::vfs::split(p).is_none() => seen.entry(d.to_path_buf()).or_insert_with(|| real_dir(d)).join(n),
            _ => p.clone(),
        };
        let outs: BTreeSet<PathBuf> = u.outs.iter().map(&mut real).collect();
        Uses {
            removes: u.removes,
            sources: u.sources.iter().map(&mut real).collect(),
            replaces: outs.iter().filter(|o| crate::vfs::split(o).is_none() && std::fs::symlink_metadata(o).is_ok()).cloned().collect(),
            outs,
            into: u.into.iter().map(|d| if crate::vfs::split(d).is_none() { real_dir(d) } else { d.clone() }).collect(),
        }
    }

    /// Whether this job must find `before` finished: it reads or removes what that one is
    /// still writing or taking away, removes what it reads, or writes in the same place.
    fn needs(&self, before: &Uses) -> bool {
        let into = |i: &[PathBuf], set: &BTreeSet<PathBuf>| i.iter().any(|d| d.ancestors().any(|a| set.contains(a)));
        meet(&self.sources, &before.outs)
            || into(&before.into, &self.sources)
            || (self.removes || before.removes) && meet(&self.sources, &before.sources)
            || meet(&self.outs, &before.outs)
            || before.removes && (meet(&self.outs, &before.sources) || into(&self.into, &before.sources))
            // over what it reads; something new beside it does no harm
            || self.outs.iter().any(|o| holds(o, &before.sources))
            || meet(&self.replaces, &before.sources)
    }
}

impl Item {
    fn waits_for(&self, before: &Item) -> bool {
        if self.after.contains(&before.id) {
            return true;
        }
        match (&self.keys, &before.keys) {
            _ if self.now || before.idle => false,
            (Some(a), Some(b)) => a.iter().any(|k| b.contains(k)),
            _ => before.since.elapsed() < UNKNOWN_HOLDS,
        }
    }
}

#[derive(Default)]
struct State {
    running: Vec<Item>,
    waiting: Vec<Item>,
}

impl State {
    /// The job the waiting one at `i` waits for: a running one, or one before it.
    fn blocker(&self, i: usize) -> Option<u64> {
        let w = &self.waiting[i];
        let stuck = self.stuck();
        let before = self.running.iter().chain(self.waiting[..i].iter());
        before.into_iter().find(|b| if stuck.contains(&b.id) { w.after.contains(&b.id) } else { w.waits_for(b) }).map(|b| b.id)
    }

    /// The waiting jobs that need one standing still, or that need such a one: they hold no
    /// disk, those after them go on.
    fn stuck(&self) -> HashSet<u64> {
        let mut still: HashSet<u64> = self.running.iter().filter(|r| r.idle).map(|r| r.id).collect();
        let mut stuck = HashSet::new();
        for w in &self.waiting {
            if w.after.iter().any(|a| still.contains(a)) {
                still.insert(w.id);
                stuck.insert(w.id);
            }
        }
        stuck
    }
}

#[derive(Default)]
pub struct Queue {
    state: Mutex<State>,
    cv: Condvar,
}

/// A running job's place; given back when dropped.
pub struct Turn<'a>(&'a Queue, u64);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().running.retain(|r| r.id != self.1);
        self.0.cv.notify_all();
    }
}

impl Queue {
    /// Puts a job at the end of the queue. `targets`: see [`Uses::of`].
    pub fn add(&self, id: u64, spec: &Spec, targets: Option<&HashMap<PathBuf, PathBuf>>) {
        let uses = Uses::of(spec, targets);
        let mut s = self.state.lock().unwrap();
        let after = s.running.iter().chain(&s.waiting).filter(|b| uses.needs(&b.uses)).map(|b| b.id).collect();
        s.waiting.push(Item { id, keys: None, uses, after, since: Instant::now(), now: false, idle: false });
    }

    /// What the job uses, found out by its own thread, and its places with the links in them
    /// followed (`uses`): with those, what it and the jobs after it need is seen again.
    pub fn set_keys(&self, id: u64, keys: Vec<String>, uses: Uses) {
        let mut s = self.state.lock().unwrap();
        if let Some(at) = s.waiting.iter().position(|w| w.id == id) {
            let w = &mut s.waiting[at];
            w.keys = Some(keys);
            w.uses.sources.extend(uses.sources);
            w.uses.outs.extend(uses.outs);
            w.uses.into.extend(uses.into);
            w.uses.replaces.extend(uses.replaces);
            for i in at..s.waiting.len() {
                let w = &s.waiting[i].uses;
                let more: Vec<u64> = if i == at {
                    s.running.iter().chain(&s.waiting[..i]).filter(|b| w.needs(&b.uses)).map(|b| b.id).collect()
                } else if w.needs(&s.waiting[at].uses) {
                    vec![id]
                } else {
                    continue;
                };
                s.waiting[i].after.extend(more);
            }
        }
        drop(s);
        self.cv.notify_all();
    }

    /// Waits for the job's turn; none when it was cancelled first. `held` is called once, if
    /// it has to wait.
    pub fn turn(&self, id: u64, cancel: &AtomicBool, held: impl FnOnce()) -> Option<Turn<'_>> {
        let mut held = Some(held);
        let mut s = self.state.lock().unwrap();
        loop {
            let i = s.waiting.iter().position(|w| w.id == id)?;
            if cancel.load(Ordering::SeqCst) {
                s.waiting.remove(i);
                drop(s);
                self.cv.notify_all();
                return None;
            }
            let free = (s.waiting[i].now || s.waiting[i].keys.is_some()) && s.blocker(i).is_none();
            if free {
                let w = s.waiting.remove(i);
                s.running.push(w);
                return Some(Turn(self, id));
            }
            if let Some(f) = held.take() {
                f();
            }
            s = self.cv.wait_timeout(s, Duration::from_millis(200)).unwrap().0;
        }
    }

    /// The waiting jobs in their order, each with the one it waits for.
    pub fn waiting(&self) -> Vec<(u64, Option<u64>)> {
        let s = self.state.lock().unwrap();
        (0..s.waiting.len()).map(|i| (s.waiting[i].id, s.blocker(i))).collect()
    }

    /// Whether a job waits for one it needs finished: it cannot be started at once.
    pub fn bound(&self, id: u64) -> bool {
        let s = self.state.lock().unwrap();
        s.waiting.iter().find(|w| w.id == id).is_some_and(|w| s.running.iter().chain(&s.waiting).any(|b| w.after.contains(&b.id)))
    }

    /// To another place of the queue, as far as the jobs it needs, or that need it, allow.
    pub fn move_to(&self, id: u64, to: usize) {
        let mut s = self.state.lock().unwrap();
        if let Some(mut i) = s.waiting.iter().position(|w| w.id == id) {
            let to = to.min(s.waiting.len() - 1);
            while i != to {
                let n = if to < i { i - 1 } else { i + 1 };
                let (first, second) = (i.min(n), i.max(n));
                if s.waiting[second].after.contains(&s.waiting[first].id) {
                    break;
                }
                s.waiting.swap(i, n);
                i = n;
            }
        }
        drop(s);
        self.cv.notify_all();
    }

    /// A running job stops for a pause or a question, or goes on.
    pub fn set_idle(&self, id: u64, idle: bool) {
        if let Some(r) = self.state.lock().unwrap().running.iter_mut().find(|r| r.id == id) {
            r.idle = idle;
        }
        self.cv.notify_all();
    }

    #[cfg(test)]
    pub fn idle(&self, id: u64) -> bool {
        self.state.lock().unwrap().running.iter().any(|r| r.id == id && r.idle)
    }

    pub fn start_now(&self, id: u64) {
        if let Some(w) = self.state.lock().unwrap().waiting.iter_mut().find(|w| w.id == id) {
            w.now = true;
        }
        self.cv.notify_all();
    }
}

/// What a job uses. A disk counts where it is written to; where it is read from only when
/// two readers get in each other's way: a spinning disk, a USB drive, a server. Nothing for
/// what ends at once: a deletion, a move within one file system or one server.
pub fn keys(spec: &Spec) -> Vec<String> {
    if matches!(spec.op, Op::Trash | Op::Delete) || (spec.op == Op::Move && spec.sources.iter().all(|s| same_place(s, &spec.dest))) {
        return Vec::new();
    }
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let mut out = Vec::new();
    let mut dirs: Vec<&Path> = spec.sources.iter().filter_map(|s| s.parent()).collect();
    dirs.sort();
    dirs.dedup();
    for (p, written) in dirs.into_iter().map(|d| (d, false)).chain(std::iter::once((spec.dest.as_path(), true))) {
        for k in place_keys(p, written, &mounts) {
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

fn same_place(a: &Path, b: &Path) -> bool {
    match (crate::vfs::split(a), crate::vfs::split(b)) {
        (Some((x, _)), Some((y, _))) => x == y,
        (None, None) => {
            let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
            // a link is moved itself: it lies where its folder does
            let a = if std::fs::symlink_metadata(a).is_ok_and(|m| m.is_symlink()) { a.parent().unwrap_or(a) } else { a };
            dev(a).is_some() && dev(a) == dev(b)
        }
        _ => false,
    }
}

fn place_keys(p: &Path, written: bool, mounts: &str) -> Vec<String> {
    if let Some((id, _)) = crate::vfs::split(p) {
        let host = crate::vfs::connection(&id).map(|c| c.host).filter(|h| !h.is_empty()).unwrap_or(id);
        return server_keys(&host);
    }
    let Some(real) = p.ancestors().find_map(|a| std::fs::canonicalize(a).ok()) else { return Vec::new() };
    let Some((source, network)) = mount_of(&real, mounts) else { return Vec::new() };
    if network {
        return server_keys(host_of(&source));
    }
    let mut disks = Vec::new();
    if let Ok(m) = std::fs::metadata(&source) {
        let (major, minor) = (libc::major(m.rdev()), libc::minor(m.rdev()));
        let dev = PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
        for d in btrfs_members(&dev, Path::new("/sys/fs/btrfs")).unwrap_or_else(|| vec![dev]) {
            disks_of(&d, &mut disks, 0);
        }
    }
    disks.into_iter().filter(|(_, slow)| written || *slow).map(|(d, _)| format!("disk:{d}")).collect()
}

/// A server by its name and by its addresses: a connection may have the one, a mount the other.
fn server_keys(host: &str) -> Vec<String> {
    use std::net::ToSocketAddrs;
    let mut out = vec![format!("net:{}", host.to_lowercase())];
    for a in (host, 0).to_socket_addrs().into_iter().flatten() {
        let k = format!("net:{}", a.ip());
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

/// All the devices of the btrfs a block device is part of: the mount names only one.
fn btrfs_members(dev: &Path, btrfs: &Path) -> Option<Vec<PathBuf>> {
    let name = std::fs::canonicalize(dev).ok()?.file_name()?.to_owned();
    std::fs::read_dir(btrfs)
        .ok()?
        .flatten()
        .map(|e| e.path().join("devices"))
        .find(|d| d.join(&name).exists())
        .map(|d| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect())
}

/// The source of the mount holding `p`, and whether it is a server. The last one of the
/// table wins: it hides the others at the same place.
fn mount_of(p: &Path, mounts: &str) -> Option<(String, bool)> {
    let mut best: Option<(usize, String, bool)> = None;
    for line in mounts.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        let Some(sep) = f.iter().position(|x| *x == "-") else { continue };
        let (Some(at), Some(kind), Some(source)) = (f.get(4), f.get(sep + 1), f.get(sep + 2)) else { continue };
        let at = crate::trash::unescape_mount(at);
        let depth = at.components().count();
        if p.starts_with(&at) && best.as_ref().is_none_or(|b| depth >= b.0) {
            let network = matches!(*kind, "cifs" | "smb3" | "nfs" | "nfs4" | "fuse.sshfs" | "fuse.rclone" | "davfs" | "9p");
            best = Some((depth, crate::trash::unescape_mount(source).to_string_lossy().into_owned(), network));
        }
    }
    best.map(|(_, s, n)| (s, n))
}

/// The server in a mount's source: `//nas/share`, `nas:/path`, `me@nas:/path`.
fn host_of(source: &str) -> &str {
    let s = source.strip_prefix("//").unwrap_or(source);
    let s = s.split(['/', ':']).next().unwrap_or(s);
    s.rsplit('@').next().unwrap_or(s)
}

/// The physical disks under a block device (a partition, an encrypted or logical volume),
/// each with whether two readers slow it down.
fn disks_of(sys: &Path, out: &mut Vec<(String, bool)>, depth: u32) {
    let Ok(mut dir) = std::fs::canonicalize(sys) else { return };
    if dir.join("partition").exists() {
        dir.pop();
    }
    let under: Vec<PathBuf> = std::fs::read_dir(dir.join("slaves")).into_iter().flatten().flatten().map(|e| e.path()).collect();
    if !under.is_empty() && depth < 8 {
        under.iter().for_each(|u| disks_of(u, out, depth + 1));
        return;
    }
    let is = |f: &str| std::fs::read_to_string(dir.join(f)).is_ok_and(|t| t.trim() == "1");
    let slow = is("queue/rotational") || is("removable") || dir.components().any(|c| c.as_os_str().to_string_lossy().starts_with("usb"));
    let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if !out.iter().any(|(n, _)| *n == name) {
        out.push((name, slow));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Conflict;

    fn spec(op: Op, src: &str, dest: &str) -> Spec {
        Spec { op, sources: vec![src.into()], dest: dest.into(), verify: false, policy: Conflict::Ask }
    }

    fn put(q: &Queue, id: u64, op: Op, src: &str, keys: &[&str]) {
        // each to a folder of its own: only the keys tell them apart
        q.add(id, &spec(op, src, &format!("/dest/{id}")), None);
        q.set_keys(id, keys.iter().map(|k| k.to_string()).collect(), Uses::default());
    }

    #[test]
    fn jobs_of_one_disk_wait_and_the_others_do_not() {
        let q = Queue::default();
        let go = AtomicBool::new(false);
        put(&q, 1, Op::Copy, "/a", &["disk:sda", "net:nas"]);
        put(&q, 2, Op::Copy, "/b", &["net:nas"]);
        put(&q, 3, Op::Copy, "/c", &["disk:sdb"]);
        put(&q, 4, Op::Copy, "/d", &["net:nas"]);
        let one = q.turn(1, &go, || {}).unwrap();
        let _three = q.turn(3, &go, || panic!("nothing in common: it does not wait")).unwrap();
        assert_eq!(q.waiting(), vec![(2, Some(1)), (4, Some(1))]);
        q.move_to(4, 0);
        drop(one);
        assert_eq!(q.waiting(), vec![(4, None), (2, Some(4))], "the new order decides");
        let _four = q.turn(4, &go, || {}).unwrap();
        q.start_now(2);
        assert!(q.turn(2, &go, || {}).is_some());
    }

    /// Its disks only: who needs what it writes still waits.
    #[test]
    fn a_job_that_stands_still_frees_its_disks() {
        let q = Queue::default();
        let go = AtomicBool::new(false);
        put(&q, 1, Op::Copy, "/a", &["net:nas"]);
        put(&q, 2, Op::Copy, "/b", &["net:nas"]);
        put(&q, 3, Op::Copy, "/dest/1/a", &["net:nas"]);
        put(&q, 4, Op::Copy, "/d", &["net:nas"]);
        let one = q.turn(1, &go, || {}).unwrap();
        assert_eq!(q.waiting(), [(2, Some(1)), (3, Some(1)), (4, Some(1))]);
        q.set_idle(1, true);
        q.move_to(2, 2);
        assert_eq!(q.waiting(), [(3, Some(1)), (4, None), (2, Some(4))], "3 waits for the one that stands still: it holds no disk");
        q.move_to(2, 0);
        assert_eq!(q.waiting()[0], (2, None));
        let two = q.turn(2, &go, || panic!("the disk is free")).unwrap();
        assert_eq!(q.waiting(), [(3, Some(1)), (4, Some(2))]);
        q.set_idle(1, false);
        drop(two);
        assert_eq!(q.waiting(), [(3, Some(1)), (4, Some(1))], "it goes on: its disk is taken again");
        drop(one);
        assert_eq!(q.waiting()[0], (3, None));
    }

    #[test]
    fn nothing_is_removed_before_it_has_been_copied() {
        let q = Queue::default();
        put(&q, 1, Op::Copy, "/films/a", &["net:nas"]);
        put(&q, 2, Op::Trash, "/films", &[]);
        put(&q, 3, Op::Trash, "/other", &[]);
        assert_eq!(q.waiting(), vec![(1, None), (2, Some(1)), (3, None)]);
    }

    fn needs(second: Spec, first: Spec) -> bool {
        Uses::of(&second, None).needs(&Uses::of(&first, None))
    }

    #[test]
    fn what_is_still_being_written_is_waited_for() {
        let first = || spec(Op::Copy, "/a/film", "/ssd");
        assert!(needs(spec(Op::Copy, "/ssd/film", "/usb"), first()), "a copy of the copy");
        assert!(needs(spec(Op::Copy, "/ssd/film/x", "/usb"), first()));
        assert!(needs(spec(Op::Copy, "/ssd", "/usb"), first()), "the folder it is in");
        assert!(needs(spec(Op::Trash, "/ssd/film", ""), first()));
        assert!(needs(spec(Op::Copy, "/b/film", "/ssd"), first()), "the same name");
        assert!(!needs(spec(Op::Copy, "/ssd/film2", "/usb"), first()));
        assert!(!needs(spec(Op::Copy, "/a/film", "/usb"), first()), "two may read");
        assert!(!needs(spec(Op::Copy, "/b/new", "/a/film"), first()), "something new beside what is read");
        assert!(needs(spec(Op::Copy, "/a/x", "/usb"), spec(Op::Move, "/a", "/ssd")), "it is being taken away");
        assert!(needs(spec(Op::Copy, "/b/film", "/ssd"), spec(Op::Trash, "/ssd/film", "")), "the new one after the old is gone");
        let folder = Op::Extract { into_folder: true };
        assert!(needs(spec(Op::Copy, "/d/pack", "/usb"), spec(folder, "/x/pack.tar.zst", "/d")));
        assert!(needs(spec(Op::Copy, "/d", "/usb"), spec(Op::Extract { into_folder: false }, "/x/p.zip", "/d")));
        assert!(needs(spec(Op::Copy, "/a/film", "/usb"), spec(Op::Sync { base: "/s".into(), expect: Default::default() }, "/s/film/1", "/a")));
    }

    /// Neither "start now" nor a drag puts a job before the one it needs; the others move.
    #[test]
    fn what_a_job_needs_stays_before_it() {
        let q = Queue::default();
        let go = AtomicBool::new(false);
        let add = |id, s: Spec, k: &str| {
            q.add(id, &s, None);
            q.set_keys(id, vec![k.into()], Uses::default());
        };
        add(1, spec(Op::Copy, "/z", "/ssd"), "disk:ssd");
        add(2, spec(Op::Copy, "/a", "/ssd"), "disk:ssd");
        add(3, spec(Op::Copy, "/ssd/a", "/usb"), "disk:usb");
        add(4, spec(Op::Copy, "/b", "/ssd"), "disk:ssd");
        let one = q.turn(1, &go, || {}).unwrap();
        assert_eq!(q.waiting(), [(2, Some(1)), (3, Some(2)), (4, Some(1))]);
        q.start_now(3);
        assert!(q.bound(3) && !q.bound(4));
        assert_eq!(q.waiting()[1], (3, Some(2)));
        q.move_to(3, 0);
        q.move_to(2, 2);
        assert_eq!(q.waiting().iter().map(|w| w.0).collect::<Vec<_>>(), [2, 3, 4]);
        q.move_to(4, 0);
        assert_eq!(q.waiting().iter().map(|w| w.0).collect::<Vec<_>>(), [4, 2, 3]);
        q.start_now(2);
        let two = q.turn(2, &go, || {}).unwrap();
        assert_eq!(q.waiting()[1], (3, Some(2)), "still written");
        drop(two);
        assert!(q.turn(3, &go, || {}).is_some());
        drop(one);
    }

    /// A folder is being copied: what is new may come into it, what is there is replaced
    /// only after.
    #[test]
    fn a_file_being_read_is_not_replaced() {
        let t = std::env::temp_dir().join(format!("ryfile-qover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("down")).unwrap();
        std::fs::write(t.join("down/old"), b"x").unwrap();
        let down = t.join("down").to_string_lossy().into_owned();
        let backup = Uses::real(&spec(Op::Copy, &down, "/usb"), None);
        assert!(Uses::real(&spec(Op::Copy, "/b/old", &down), None).needs(&backup));
        assert!(!Uses::real(&spec(Op::Copy, "/b/new", &down), None).needs(&backup));
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// The second copies through a link what the first writes; it is seen whichever of the two
    /// finds out its places first.
    #[test]
    fn a_link_does_not_hide_what_is_written() {
        let t = std::env::temp_dir().join(format!("ryfile-qlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("real/x")).unwrap();
        std::os::unix::fs::symlink(t.join("real"), t.join("link")).unwrap();
        let path = |p: &str| t.join(p).to_string_lossy().into_owned();
        // the folder "new" is not there yet
        let first = spec(Op::Copy, "/a/film", &path("link/new"));
        let second = spec(Op::Copy, &path("real/new/film"), "/usb");
        for order in [[1, 2], [2, 1]] {
            let q = Queue::default();
            q.add(1, &first, None);
            q.add(2, &second, None);
            assert!(!q.bound(2));
            for id in order {
                q.set_keys(id, vec![format!("disk:{id}")], Uses::real(if id == 1 { &first } else { &second }, None));
            }
            assert_eq!(q.waiting(), [(1, None), (2, Some(1))]);
        }
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_server_is_the_same_by_name_and_by_address() {
        assert!(server_keys("LocalHost").contains(&"net:localhost".to_string()));
        let ip = server_keys("127.0.0.1");
        assert!(server_keys("localhost").iter().any(|k| ip.contains(k)));
    }

    #[test]
    fn a_btrfs_is_all_its_disks() {
        let t = std::env::temp_dir().join(format!("ryfile-btrfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        for d in ["dev/sda1", "dev/sdb1", "fs/u1/devices/sda1", "fs/u1/devices/sdb1", "fs/u2/devices/sdc1", "fs/features"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        let mut m: Vec<_> = btrfs_members(&t.join("dev/sdb1"), &t.join("fs")).unwrap().iter().map(|p| p.file_name().unwrap().to_owned()).collect();
        m.sort();
        assert_eq!(m, ["sda1", "sdb1"]);
        assert!(btrfs_members(&t.join("dev"), &t.join("fs")).is_none());
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_cancelled_job_leaves_the_queue() {
        let q = Queue::default();
        put(&q, 1, Op::Copy, "/a", &["net:nas"]);
        assert!(q.turn(1, &AtomicBool::new(true), || {}).is_none());
        assert!(q.waiting().is_empty());
    }

    #[test]
    fn a_path_belongs_to_the_deepest_mount() {
        let t = "1 0 0:30 / / rw - btrfs /dev/nvme0n1p2 rw\n2 1 0:40 / /mnt/nas rw - autofs /etc/auto rw\n3 2 0:41 / /mnt/nas rw - cifs //NAS/Film rw\n";
        assert_eq!(mount_of(Path::new("/home/x"), t), Some(("/dev/nvme0n1p2".into(), false)));
        assert_eq!(mount_of(Path::new("/mnt/nas/x"), t), Some(("//NAS/Film".into(), true)));
        assert_eq!(host_of("//NAS/Film"), "NAS");
        assert_eq!(host_of("me@box:/srv"), "box");
        assert_eq!(host_of("box:/srv"), "box");
    }
}
