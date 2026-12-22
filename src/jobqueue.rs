//! Which transfers run and which wait: a job waits for those before it that use the same
//! disk, server or USB drive, so that two copies do not slow each other down; jobs with
//! nothing in common run together. The order can be changed and a job started at once.

use crate::jobs::{Op, Spec};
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
    sources: Vec<PathBuf>,
    /// it takes its sources away: never while a job before it still has to read them
    removes: bool,
    since: Instant,
    /// started by hand: waits for nothing
    now: bool,
}

impl Item {
    fn waits_for(&self, before: &Item) -> bool {
        if self.removes && self.sources.iter().any(|a| before.sources.iter().any(|b| crate::jobs::nested(a, b))) {
            return true;
        }
        match (&self.keys, &before.keys) {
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
        if w.now {
            return None;
        }
        self.running.iter().chain(&self.waiting[..i]).find(|b| w.waits_for(b)).map(|b| b.id)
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
    /// Puts a job at the end of the queue.
    pub fn add(&self, id: u64, spec: &Spec) {
        let removes = matches!(spec.op, Op::Move | Op::Trash | Op::Delete);
        let item = Item { id, keys: None, sources: spec.sources.clone(), removes, since: Instant::now(), now: false };
        self.state.lock().unwrap().waiting.push(item);
    }

    /// What the job uses, found out by its own thread.
    pub fn set_keys(&self, id: u64, keys: Vec<String>) {
        if let Some(w) = self.state.lock().unwrap().waiting.iter_mut().find(|w| w.id == id) {
            w.keys = Some(keys);
        }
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
            let free = s.waiting[i].now || (s.waiting[i].keys.is_some() && s.blocker(i).is_none());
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

    pub fn move_to(&self, id: u64, to: usize) {
        let mut s = self.state.lock().unwrap();
        if let Some(from) = s.waiting.iter().position(|w| w.id == id) {
            crate::sideorder::move_in(&mut s.waiting, from, to);
        }
        drop(s);
        self.cv.notify_all();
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
        return vec![format!("net:{}", host.to_lowercase())];
    }
    let Some(real) = p.ancestors().find_map(|a| std::fs::canonicalize(a).ok()) else { return Vec::new() };
    let Some((source, network)) = mount_of(&real, mounts) else { return Vec::new() };
    if network {
        return vec![format!("net:{}", host_of(&source).to_lowercase())];
    }
    let mut disks = Vec::new();
    if let Ok(m) = std::fs::metadata(&source) {
        let (major, minor) = (libc::major(m.rdev()), libc::minor(m.rdev()));
        disks_of(Path::new(&format!("/sys/dev/block/{major}:{minor}")), &mut disks, 0);
    }
    disks.into_iter().filter(|(_, slow)| written || *slow).map(|(d, _)| format!("disk:{d}")).collect()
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
        q.add(id, &spec(op, src, "/dest"));
        q.set_keys(id, keys.iter().map(|k| k.to_string()).collect());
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

    #[test]
    fn nothing_is_removed_before_it_has_been_copied() {
        let q = Queue::default();
        put(&q, 1, Op::Copy, "/films/a", &["net:nas"]);
        put(&q, 2, Op::Trash, "/films", &[]);
        put(&q, 3, Op::Trash, "/other", &[]);
        assert_eq!(q.waiting(), vec![(1, None), (2, Some(1)), (3, None)]);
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
