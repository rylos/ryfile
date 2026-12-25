//! Transfers that touch a server: copy and move between this computer and SMB or SFTP
//! servers, or between two servers, and deletions on them. The same progress, pause, speed
//! limit, conflicts and verification as local copies ([`super`]); each job opens connections
//! of its own, so browsing goes on meanwhile. A connection that breaks is opened again and
//! the file being copied starts over (twice at most).

use super::{Answer, ConflictInfo, Ctx, FileState, Op, R, Status, Step, Stop};
use crate::i18n::{tr, trf};
use crate::remote::{self, Fs};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

const BLOCK: usize = 1 << 20;
const TRIES: usize = 3;

#[derive(Clone, Copy, Debug)]
struct Meta {
    dir: bool,
    /// a link: a local symbolic link, a remote link or junction
    link: bool,
    size: u64,
    mtime: i64,
    mode: u32,
}

fn local_meta(p: &Path) -> io::Result<Meta> {
    let m = std::fs::symlink_metadata(p)?;
    if m.file_type().is_symlink() {
        // a link is copied as what it leads to (a server has no links to make); a link to
        // a folder is left out, it may lead back above itself
        let t = std::fs::metadata(p)?;
        return Ok(Meta { dir: t.is_dir(), link: true, size: t.len(), mtime: t.mtime(), mode: t.mode() });
    }
    Ok(Meta { dir: m.is_dir(), link: false, size: m.len(), mtime: m.mtime(), mode: m.mode() })
}

fn remote_meta(e: &remote::Entry) -> Meta {
    Meta { dir: e.is_dir(), link: e.link, size: e.size, mtime: e.mtime, mode: e.mode }
}

/// The connections of one job, one per server, opened when first needed.
#[derive(Default)]
pub(super) struct Sides {
    fss: HashMap<String, Box<dyn Fs>>,
}

impl Sides {
    fn fs(&mut self, id: &str) -> io::Result<&dyn Fs> {
        if !self.fss.contains_key(id) {
            let fs = crate::vfs::connect(id)?;
            self.fss.insert(id.to_string(), fs);
        }
        self.get(id)
    }

    /// The open connection; none after one that broke could not be opened again.
    fn get(&self, id: &str) -> io::Result<&dyn Fs> {
        self.fss.get(id).map(|f| f.as_ref()).ok_or_else(|| remote::lost(io::ErrorKind::NotConnected, id))
    }

    fn reconnect(&mut self, id: &str) {
        self.fss.remove(id);
    }

    /// Opens the connections a path needs.
    fn ready(&mut self, p: &Path) -> io::Result<()> {
        if let Some((id, _)) = crate::vfs::split(p) {
            self.fs(&id)?;
        }
        Ok(())
    }

    fn meta(&self, p: &Path) -> io::Result<Meta> {
        match crate::vfs::split(p) {
            Some((id, parts)) => {
                let fs = self.get(&id)?;
                let e = fs.stat(&parts)?;
                let mut m = remote_meta(&e);
                if parts.len() > 1 && m.dir {
                    m.link = fs.is_link(&parts);
                }
                Ok(m)
            }
            None => local_meta(p),
        }
    }

    fn children(&self, p: &Path) -> io::Result<Vec<(String, Meta)>> {
        self.children_and_bad(p).map(|(v, _)| v)
    }

    /// The items of a folder, and those that cannot be copied with why.
    #[allow(clippy::type_complexity)]
    fn children_and_bad(&self, p: &Path) -> io::Result<(Vec<(String, Meta)>, Vec<(PathBuf, io::Error)>)> {
        let (mut v, mut bad) = (Vec::new(), Vec::new());
        match crate::vfs::split(p) {
            Some((id, parts)) => {
                for e in self.get(&id)?.list(&parts)? {
                    if remote::plain_name(&e.name) {
                        v.push((e.name.clone(), remote_meta(&e)));
                    } else if !matches!(e.name.as_str(), "" | "." | "..") {
                        bad.push((p.join(e.name.replace('/', "\u{fffd}")), io::Error::other(tr("invalid name"))));
                    }
                }
            }
            None => {
                for item in std::fs::read_dir(p)? {
                    let item = match item {
                        Ok(i) => i,
                        Err(e) => {
                            bad.push((p.to_path_buf(), e));
                            continue;
                        }
                    };
                    let Ok(name) = item.file_name().into_string() else {
                        bad.push((item.path(), io::Error::other(tr("The name is not valid text: a server cannot take it"))));
                        continue;
                    };
                    match local_meta(&item.path()) {
                        Ok(m) => v.push((name, m)),
                        Err(e) => bad.push((item.path(), e)),
                    }
                }
            }
        }
        Ok((v, bad))
    }

    fn mkdir(&self, p: &Path) -> io::Result<()> {
        match crate::vfs::split(p) {
            Some((id, parts)) => self.get(&id)?.mkdir(&parts),
            None => std::fs::create_dir(p),
        }
    }

    fn reader(&self, p: &Path) -> io::Result<Box<dyn remote::Reader>> {
        match crate::vfs::split(p) {
            Some((id, parts)) => self.get(&id)?.reader(&parts),
            None => Ok(Box::new(LocalReader::open(p)?)),
        }
    }

    fn writer(&self, p: &Path) -> io::Result<Box<dyn remote::Writer>> {
        match crate::vfs::split(p) {
            Some((id, parts)) => self.get(&id)?.writer(&parts, None),
            None => {
                let f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(p)?;
                Ok(Box::new(LocalWriter(f)))
            }
        }
    }

    fn remove(&self, p: &Path, dir: bool) -> io::Result<()> {
        match crate::vfs::split(p) {
            Some((id, parts)) => self.get(&id)?.remove(&parts, dir),
            None if dir => std::fs::remove_dir(p),
            None => std::fs::remove_file(p),
        }
    }

    /// The size, date and kind of `p` as a comparison sees them (a link as itself);
    /// `None` when it is not there or cannot be read.
    fn seen(&self, p: &Path) -> Option<super::Seen> {
        match crate::vfs::split(p) {
            Some((id, parts)) => {
                self.get(&id).ok()?.stat(&parts).ok().map(|e| super::Seen { size: if e.is_dir() { 0 } else { e.size }, mtime: e.mtime, dir: e.is_dir() })
            }
            None => std::fs::symlink_metadata(p).ok().map(|m| super::Seen { size: if m.is_dir() { 0 } else { m.len() }, mtime: m.mtime(), dir: m.is_dir() }),
        }
    }

    /// The free bytes where `p` lies, when known.
    fn free(&self, p: &Path) -> Option<u64> {
        match crate::vfs::split(p) {
            Some((id, parts)) => self.get(&id).ok()?.space(&parts).map(|(free, _)| free),
            None => crate::fsx::space(p).map(|(free, _)| free),
        }
    }

    /// Never over an existing item.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        match (crate::vfs::split(from), crate::vfs::split(to)) {
            (Some((a, pa)), Some((b, pb))) if a == b => self.get(&a)?.rename(&pa, &pb),
            (None, None) => crate::fsx::rename_noreplace(from, to),
            _ => Err(io::Error::from_raw_os_error(libc::EXDEV)),
        }
    }

    /// Puts `part` in the place of `target`; over what is there only when the user said so.
    fn place(&self, part: &Path, target: &Path, over: bool) -> io::Result<()> {
        if !over {
            return self.rename(part, target);
        }
        match (crate::vfs::split(part), crate::vfs::split(target)) {
            (Some((id, pp)), Some((_, tp))) => {
                let fs = self.get(&id)?;
                if fs.stat(&tp).is_ok() {
                    let keep = std::cell::Cell::new(false);
                    remote::replace_file(fs, &pp, &tp, &keep)
                } else {
                    fs.rename(&pp, &tp)
                }
            }
            _ => std::fs::rename(part, target),
        }
    }

    fn set_times(&self, p: &Path, m: &Meta) {
        match crate::vfs::split(p) {
            Some((id, parts)) => {
                if let Ok(fs) = self.get(&id) {
                    fs.set_mtime(&parts, m.mtime)
                }
            }
            None => {
                let t = libc::timespec { tv_sec: m.mtime, tv_nsec: 0 };
                if let Ok(c) = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()) {
                    // SAFETY: a valid C path and two timespecs
                    unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [t, t].as_ptr(), 0) };
                }
                if m.mode & 0o7777 != 0 && !m.dir {
                    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(m.mode & 0o777));
                }
            }
        }
    }

    /// A folder with everything in it.
    fn remove_tree(&self, p: &Path) -> io::Result<()> {
        match crate::vfs::split(p) {
            Some((id, parts)) => crate::vfs::remove_tree(self.get(&id)?, &parts),
            None => crate::trash::remove_tree(p),
        }
    }

    /// "name (2)", "name (3)"… free in `dir`.
    fn unique(&self, dir: &Path, name: &str) -> PathBuf {
        let (stem, ext) = crate::fsx::split_ext(name);
        for n in 2..10_000 {
            let cand = dir.join(format!("{stem} ({n}){ext}"));
            if self.meta(&cand).is_err() {
                return cand;
            }
        }
        dir.join(format!("{stem} ({}){ext}", std::process::id()))
    }
}

/// The same connection id on both sides (a rename on the server does it).
fn same_server(a: &Path, b: &Path) -> bool {
    match (crate::vfs::split(a), crate::vfs::split(b)) {
        (Some((x, _)), Some((y, _))) => x == y,
        _ => false,
    }
}

struct LocalReader {
    f: std::fs::File,
    len: u64,
    mtime: i64,
}

impl LocalReader {
    fn open(p: &Path) -> io::Result<Self> {
        // a pipe would keep the open waiting for its other end, for good
        let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(p)?;
        let m = f.metadata()?;
        if !m.is_file() {
            return Err(io::Error::other(tr("Special files (devices, sockets, pipes) are not copied")));
        }
        Ok(LocalReader { len: m.len(), mtime: m.mtime(), f })
    }
}

impl Read for LocalReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.f.read(buf)
    }
}

impl io::Seek for LocalReader {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        self.f.seek(pos)
    }
}

impl remote::Reader for LocalReader {
    fn len(&self) -> u64 {
        self.len
    }
    fn ident(&self) -> remote::Ident {
        remote::Ident { size: self.len, mtime: self.mtime, change: 0 }
    }
}

struct LocalWriter(std::fs::File);

impl Write for LocalWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl remote::Writer for LocalWriter {
    fn finish(self: Box<Self>) -> io::Result<()> {
        self.0.sync_all()
    }
}

/// Where a file is written until complete (Dolphin's `<name>.part`): a crash leaves it in
/// sight, the next copy of the file writes over it.
fn part_of(dst: &Path) -> PathBuf {
    dst.with_file_name(crate::fsx::part_leaf(&dst.file_name().unwrap_or_default().to_string_lossy()))
}

fn describe(e: &io::Error) -> String {
    crate::vfs::describe(e)
}

fn name_of(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The size of a job that waits for its turn ([`super::measure`]), one end on a server.
pub(super) fn measure(job: &super::Job) {
    let mut sides = Sides::default();
    if job.spec.sources.iter().any(|p| sides.ready(p).is_err()) {
        return;
    }
    let (mut bytes, mut files) = (0u64, 0u64);
    let mut stack: Vec<PathBuf> = Vec::new();
    for s in &job.spec.sources {
        let Ok(m) = sides.meta(s) else { continue };
        files += 1;
        if m.dir { stack.push(s.clone()) } else { bytes += m.size }
    }
    while let Some(d) = stack.pop() {
        if !super::waits(job) {
            return;
        }
        for (n, m) in sides.children(&d).unwrap_or_default() {
            files += 1;
            if !m.dir {
                bytes += m.size;
            } else if !m.link {
                stack.push(d.join(n));
            }
        }
    }
    super::measured(job, bytes, files);
}

/// The end of a second try of a move: with everything arrived, the originals copied by the
/// first try go, each only if it is still what was copied and its copy is there; then the
/// folders left empty. What stays is said.
pub(super) fn finish_move(cx: &mut Ctx) {
    let Some(retry) = cx.job.retry.as_ref() else { return };
    {
        let p = cx.p();
        if !p.errors.is_empty() || p.skipped > 0 {
            return;
        }
    }
    let mut sides = Sides::default();
    for p in retry.copied.iter().flat_map(|c| [&c.src, &c.dst]).chain(&retry.roots) {
        if let Err(e) = sides.ready(p) {
            cx.error(p, trf("Copied, but the original could not be removed: {}", &[&describe(&e)]));
            return;
        }
    }
    cx.step(Step::Remove);
    for c in &retry.copied {
        if cx.checkpoint(0).is_err() {
            return;
        }
        remove_original(cx, &sides, c, true);
    }
    for r in &retry.roots {
        prune(&sides, r);
    }
}

/// Takes away the original of a file a move has copied, only if it is still what was copied
/// and, with `check`, its copy is there. What stays is said.
fn remove_original(cx: &mut Ctx, sides: &Sides, c: &super::Copied, check: bool) {
    let Some(src) = sides.seen(&c.src) else { return };
    // a link by itself or by what it leads to, as it was seen when copied
    let followed = |p: &Path| sides.meta(p).ok().map(|m| super::Seen { size: m.size, mtime: m.mtime, dir: m.dir });
    let there = |d: Option<super::Seen>| d.is_some_and(|d| !d.dir && d.size == c.was.size);
    // some servers list a file being written as it was before: the file itself is asked
    let opened = match crate::vfs::split(&c.src) {
        Some((id, parts)) => sides.get(&id).and_then(|fs| fs.opened(&parts)),
        None => Ok(None),
    };
    let opened = match opened {
        Ok(o) => o,
        Err(e) => {
            cx.error(&c.src, trf("Copied, but the original could not be removed: {}", &[&describe(&e)]));
            return;
        }
    };
    if src != c.was && followed(&c.src) != Some(c.was) || opened.is_some_and(|o| o != (c.was.size, c.was.mtime)) {
        cx.error(&c.src, tr("Changed since it was copied: the original stays").into());
    } else if check && !there(sides.seen(&c.dst)) && !there(followed(&c.dst)) {
        cx.error(&c.src, tr("Its copy is no longer there: the original stays").into());
    } else if let Err(e) = remove_from(sides, &c.src, false) {
        cx.error(&c.src, trf("Copied, but the original could not be removed: {}", &[&describe(&e)]));
    }
}

/// Removes a file or an empty folder, also out of a read-only folder of this computer.
fn remove_from(sides: &Sides, p: &Path, dir: bool) -> io::Result<()> {
    let r = sides.remove(p, dir);
    if let Err(e) = &r
        && e.kind() == io::ErrorKind::PermissionDenied
        && !crate::vfs::is_remote(p)
        && let Some(up) = p.parent()
        && let Ok(m) = std::fs::metadata(up)
        && m.mode() & 0o300 != 0o300
        && std::fs::set_permissions(up, std::fs::Permissions::from_mode(m.mode() & 0o7777 | 0o700)).is_ok()
    {
        return sides.remove(p, dir);
    }
    r
}

/// Takes away the originals of what a move has copied so far, once the copies are written
/// on the disk: without power in between, one of the two is there.
pub(super) fn settle(cx: &mut Ctx, sides: &mut Sides) {
    cx.settled = std::time::Instant::now();
    if cx.pending.is_empty() {
        return;
    }
    let dest = cx.job.spec.dest.clone();
    if !crate::vfs::is_remote(&dest) {
        cx.step(Step::Flush);
        if let Err(e) = sync_disk(&dest) {
            cx.error(&dest, trf("Copied, but the original could not be removed: {}", &[&describe(&e)]));
            // a second try takes them away
            let left = std::mem::take(&mut cx.pending).into_iter().flat_map(|p| p.copied);
            cx.job.files.lock().unwrap().copied.extend(left);
            return;
        }
    }
    cx.step(Step::Remove);
    for p in std::mem::take(&mut cx.pending) {
        // the server may have closed a connection that was idle meanwhile
        let root = match on_server(cx, sides, [&p.root, &p.root], |s| s.meta(&p.root)) {
            Ok(m) => m,
            Err(e) if remote::retryable(&e) => {
                cx.error(&p.root, trf("Copied, but the original could not be removed: {}", &[&describe(&e)]));
                cx.job.files.lock().unwrap().copied.extend(p.copied);
                continue;
            }
            // a broken link moved: it leads nowhere, it is there all the same
            Err(_) => Meta { dir: false, link: true, size: 0, mtime: 0, mode: 0 },
        };
        let errors = cx.p().errors.len();
        for c in &p.copied {
            remove_original(cx, sides, c, false);
        }
        if root.dir && !root.link && !prune(sides, &p.root) && !p.quiet && cx.p().errors.len() == errors {
            match sides.meta(&p.root) {
                Err(e) if remote::retryable(&e) => cx.error(&p.root, trf("Copied, but the original could not be removed: {}", &[&describe(&e)])),
                Err(_) => {}
                Ok(_) => cx.error(&p.root, tr("Something was added to it while it was moved: the folder stays").into()),
            }
        }
        if cx.p().errors.len() > errors {
            cx.job.files.lock().unwrap().copied.extend(p.copied);
        }
    }
    cx.settled = std::time::Instant::now();
}

/// Waits until the file system of `p` has written what it holds in memory.
fn sync_disk(p: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let d = std::fs::File::open(p)?;
    // SAFETY: an open descriptor
    if unsafe { libc::syncfs(d.as_raw_fd()) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Which folders are one and the same under two paths: mounted twice, or reached by two
/// connections. Moving an item there would replace it by its copy, then delete it.
#[derive(Default)]
pub(super) struct Places(HashMap<(PathBuf, PathBuf), bool>);

impl Places {
    /// Whether `src` and `target` are the same item. Looked into only when they look alike.
    pub(super) fn same(&mut self, sides: &Sides, src: &Path, target: &Path) -> bool {
        let (Some(a), Some(b)) = (src.parent(), target.parent()) else { return false };
        if src.file_name() != target.file_name() {
            return false;
        }
        let (Some(x), Some(y)) = (sides.seen(src), sides.seen(target)) else { return false };
        if (x.dir, x.size) != (y.dir, y.size) || x.mtime.abs_diff(y.mtime) > 2 {
            return false;
        }
        *self.0.entry((a.to_path_buf(), b.to_path_buf())).or_insert_with(|| {
            if !crate::vfs::is_remote(a) && !crate::vfs::is_remote(b) {
                let id = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
                if id(a).is_some() && id(a) == id(b) {
                    return true;
                }
            }
            // a file made in one shows up in the other
            let name = format!(".ryfile-same-{}", crate::conns::new_id());
            let probe = b.join(&name);
            let made = sides.writer(&probe).and_then(|w| w.finish());
            let there = made.is_ok() && sides.seen(&a.join(&name)).is_some();
            let _ = sides.remove(&probe, false);
            there
        })
    }
}

/// Runs `f`; when the connection has broken it is opened again and `f` run once more. With
/// the server gone the job tries nothing else ([`Ctx::lost`]).
fn on_server<T>(cx: &mut Ctx, sides: &mut Sides, paths: [&Path; 2], f: impl Fn(&Sides) -> io::Result<T>) -> io::Result<T> {
    match f(sides) {
        Err(e) if remote::retryable(&e) => {
            open_again(cx, sides, paths)?;
            let r = f(sides);
            cx.lost |= r.as_ref().is_err_and(remote::retryable);
            r
        }
        r => r,
    }
}

fn open_again(cx: &mut Ctx, sides: &mut Sides, paths: [&Path; 2]) -> io::Result<()> {
    cx.step(Step::Reconnect);
    let ids: Vec<String> = paths.into_iter().filter_map(crate::vfs::split).map(|(id, _)| id).collect();
    ids.iter().for_each(|id| sides.reconnect(id));
    for id in &ids {
        if let Err(e) = sides.fs(id) {
            cx.lost = true;
            return Err(e);
        }
    }
    cx.step(Step::Work);
    Ok(())
}

/// Removes a folder and those in it when nothing else is left in them.
fn prune(sides: &Sides, dir: &Path) -> bool {
    if !crate::vfs::is_remote(dir) {
        // by their own names, text or not
        let Ok(rd) = std::fs::read_dir(dir) else { return false };
        let kids: Vec<_> = rd.collect();
        let mut empty = true;
        for k in kids {
            empty &= k.is_ok_and(|k| k.file_type().is_ok_and(|t| t.is_dir()) && prune(sides, &k.path()));
        }
        return empty && remove_from(sides, dir, true).is_ok();
    }
    if !sides.meta(dir).is_ok_and(|m| m.dir && !m.link) {
        return false;
    }
    let Ok(kids) = sides.children(dir) else { return false };
    let mut empty = true;
    for (n, m) in kids {
        empty &= m.dir && !m.link && prune(sides, &dir.join(n));
    }
    // asked again without leaving any name out: some servers remove a folder with all in it
    let bare = match crate::vfs::split(dir) {
        Some((id, parts)) => sides.get(&id).and_then(|fs| fs.list(&parts)).is_ok_and(|l| l.is_empty()),
        None => std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none()),
    };
    empty && bare && sides.remove(dir, true).is_ok()
}

/// The folders above `target` that are missing, made.
fn make_parents(sides: &Sides, target: &Path, top: &Path) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut up = target.parent();
    while let Some(d) = up {
        if d == top || sides.meta(d).is_ok() {
            break;
        }
        missing.push(d.to_path_buf());
        up = d.parent();
    }
    missing.iter().rev().try_for_each(|d| sides.mkdir(d))
}

/// Totals for the progress.
fn scan(cx: &mut Ctx, sides: &Sides, roots: &[PathBuf]) -> R<()> {
    let (mut bytes, mut files) = (0u64, 0u64);
    let mut stack: Vec<(PathBuf, Option<Meta>)> = roots.iter().rev().map(|p| (p.clone(), None)).collect();
    while let Some((p, m)) = stack.pop() {
        if cx.job.cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        let m = match m {
            Some(m) => m,
            None => match sides.meta(&p) {
                Ok(m) => m,
                Err(_) => continue,
            },
        };
        files += 1;
        if m.dir {
            if !m.link
                && let Ok(mut kids) = sides.children(&p)
            {
                kids.sort_by(|a, b| crate::fsx::natural_cmp(&a.0, &b.0).then_with(|| a.0.cmp(&b.0)));
                // the list in the order the copy goes
                stack.extend(kids.into_iter().rev().map(|(n, km)| (p.join(n), Some(km))));
            }
        } else {
            bytes += m.size;
            cx.list(&p, m.size);
        }
        if files.is_multiple_of(256) {
            let mut pr = cx.p();
            pr.total_bytes = bytes;
            pr.total_files = files;
            drop(pr);
            cx.job.repaint();
        }
    }
    let mut pr = cx.p();
    pr.total_bytes = bytes;
    pr.total_files = files;
    Ok(())
}

pub(super) fn transfer(cx: &mut Ctx) -> R<()> {
    let spec = cx.job.spec.clone();
    transfer_items(cx, &spec.sources, &spec.dest, spec.op == Op::Move)
}

/// Copies (or moves) `sources` into the folder `dest`, one side or both on a server.
pub(super) fn transfer_items(cx: &mut Ctx, sources: &[PathBuf], dest: &Path, moving: bool) -> R<()> {
    let spec = super::Spec {
        op: if moving { Op::Move } else { Op::Copy },
        sources: sources.to_vec(),
        dest: dest.to_path_buf(),
        verify: false,
        policy: cx.job.spec.policy,
    };
    let mut sides = Sides::default();
    for p in spec.sources.iter().chain(std::iter::once(&spec.dest)) {
        if let Err(e) = sides.ready(p) {
            cx.error(p, describe(&e));
            cx.none_done();
            return Ok(());
        }
    }
    for s in &spec.sources {
        if (spec.dest.starts_with(s) || spec.dest == *s) && sides.meta(s).map(|m| m.dir).unwrap_or(false) {
            cx.error(s, tr("Cannot copy or move a folder into itself").into());
            return Ok(());
        }
    }
    match sides.meta(&spec.dest) {
        Ok(m) if m.dir => {}
        Ok(_) => {
            cx.error(&spec.dest, tr("The destination is not a folder").into());
            return Ok(());
        }
        Err(e) => {
            cx.error(&spec.dest, describe(&e));
            cx.none_done();
            return Ok(());
        }
    }
    scan(cx, &sides, &spec.sources)?;
    if !spec.sources.iter().all(|s| same_server(s, &spec.dest)) {
        super::note_room(cx, sides.free(&spec.dest));
    }
    cx.p().status = Status::Running;
    let r = transfer_each(cx, &mut sides, &spec, moving);
    // also after a cancel: what has arrived whole leaves its original
    if moving {
        settle(cx, &mut sides);
    }
    r?;
    if moving {
        finish_move(cx);
    }
    Ok(())
}

fn transfer_each(cx: &mut Ctx, sides: &mut Sides, spec: &super::Spec, moving: bool) -> R<()> {
    let mut places = Places::default();
    for src in &spec.sources {
        let name = name_of(src);
        let again = cx.target(src);
        let sm = match on_server(cx, sides, [src, &spec.dest], |s| s.meta(src)) {
            Ok(m) => m,
            Err(e) => {
                if !cx.lost {
                    cx.error(src, describe(&e));
                } else {
                    let target = again.unwrap_or_else(|| spec.dest.join(&name));
                    left_out(cx, src, &target, Some(&e));
                }
                continue;
            }
        };
        let same = match &again {
            None => src.parent() == Some(spec.dest.as_path()) || places.same(sides, src, &spec.dest.join(&name)),
            // on a second try only a move onto itself matters
            Some(t) => moving && places.same(sides, src, t),
        };
        if same {
            if moving {
                continue;
            }
            let target = sides.unique(&spec.dest, &name);
            copy_tree(cx, sides, src, &target, sm, true)?;
            continue;
        }
        if let Some(t) = &again
            && let Err(e) = make_parents(sides, t, &spec.dest)
        {
            cx.error(t, describe(&e));
            continue;
        }
        let target = again.unwrap_or_else(|| spec.dest.join(&name));
        if moving && same_server(src, &target) && move_on_server(cx, sides, src, &target, sm)? {
            continue;
        }
        let mark = cx.copied();
        let ok = copy_tree(cx, sides, src, &target, sm, true)?;
        if moving && ok {
            cx.arrived(src, mark);
            if cx.settled.elapsed() > super::SETTLE_EVERY {
                settle(cx, sides);
            }
        }
    }
    Ok(())
}

/// Notes an item not tried because its server is gone, for another try. The error is told
/// once, by the first of them.
fn left_out(cx: &mut Ctx, src: &Path, dst: &Path, why: Option<&io::Error>) {
    if let Some(e) = why {
        cx.error(src, describe(e));
    }
    let mut f = cx.job.files.lock().unwrap();
    f.failed.push((src.to_path_buf(), dst.to_path_buf()));
    if f.set(src, FileState::Failed).is_none() {
        f.set_below(src, FileState::Failed);
    }
}

/// The synchronization of two folders where one is on a server (an `Op::Sync`): each source
/// below `base` lands at its relative path below the destination; missing folders are
/// made, an existing file is replaced (on this computer its old version goes to the trash
/// first, else it is not replaced; a server has none, the confirmation said so). An item
/// that changed since the comparison, on either side, is skipped.
pub(super) fn sync(cx: &mut Ctx, base: &Path, expect: &std::collections::BTreeMap<PathBuf, super::Expect>) -> R<()> {
    let spec = cx.job.spec.clone();
    let real = |p: &Path| if crate::vfs::is_remote(p) { p.to_path_buf() } else { std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()) };
    if super::nested(base, &spec.dest) || super::nested(&real(base), &real(&spec.dest)) {
        cx.error(&spec.dest, tr("A folder is not synchronized with one inside it or holding it").into());
        return Ok(());
    }
    let mut sides = Sides::default();
    for p in spec.sources.iter().chain(std::iter::once(&spec.dest)) {
        if let Err(e) = sides.ready(p) {
            cx.error(p, describe(&e));
            return Ok(());
        }
    }
    scan(cx, &sides, &spec.sources)?;
    let need = cx.p().total_bytes;
    let same_place = same_server(base, &spec.dest);
    if !same_place
        && let Some(free) = sides.free(&spec.dest)
        && free < need
    {
        cx.error(&spec.dest, super::no_room_text(need, free));
        return Ok(());
    }
    cx.p().status = Status::Running;
    for src in &spec.sources {
        cx.checkpoint(0)?;
        let rel = match src.strip_prefix(base) {
            Ok(rel) if super::plain_rel(rel) => rel,
            _ => {
                cx.error(src, tr("Invalid path").into());
                continue;
            }
        };
        let target = spec.dest.join(rel);
        let sm = match sides.meta(src) {
            Ok(m) => m,
            Err(e) => {
                cx.error(src, describe(&e));
                continue;
            }
        };
        if let Some(e) = expect.get(rel)
            && !e.holds(sides.seen(src), sides.seen(&target))
        {
            cx.error(src, tr("Changed after the comparison: skipped").into());
            skip_tree(cx, &sides, src, sm);
            continue;
        }
        if let Err(e) = make_parents(&sides, &target, &spec.dest) {
            cx.error(&target, describe(&e));
            continue;
        }
        if !crate::vfs::is_remote(&target)
            && let Ok(dm) = std::fs::symlink_metadata(&target)
            && !(dm.is_dir() && sm.dir)
        {
            match crate::trash::trash(&target) {
                Ok(to) => cx.p().trashed.push((to, target.clone())),
                Err(e) => {
                    cx.error(&target, trf("Not replaced: it could not be moved to the trash: {}", &[&e]));
                    skip_tree(cx, &sides, src, sm);
                    continue;
                }
            }
        }
        copy_tree(cx, &mut sides, src, &target, sm, true)?;
    }
    Ok(())
}

/// A move on one server: a rename there. `false`: not done, copy instead (a conflict asked
/// to merge into an existing folder, or the server refused).
fn move_on_server(cx: &mut Ctx, sides: &mut Sides, src: &Path, dst: &Path, sm: Meta) -> R<bool> {
    let stays = {
        let f = cx.job.files.lock().unwrap();
        if sm.dir { f.skips_below(src) } else { f.skips(src) }
    };
    if stays {
        // something in it stays: item by item
        return Ok(false);
    }
    let Some(before) = cx.enter(src, sm.dir, sm.size) else { return Ok(true) };
    let (errors, skipped) = (before.errors, before.skipped);
    if !rename_there(cx, sides, src, dst, sm)? {
        return Ok(false);
    }
    let ok = {
        let p = cx.p();
        p.errors.len() == errors && p.skipped == skipped
    };
    cx.leave(src, dst, sm.dir, ok, before);
    if sm.dir && ok {
        cx.job.files.lock().unwrap().set_below(src, FileState::Done);
    }
    Ok(true)
}

fn rename_there(cx: &mut Ctx, sides: &mut Sides, src: &Path, dst: &Path, sm: Meta) -> R<bool> {
    let mut target = dst.to_path_buf();
    if let Ok(dm) = sides.meta(dst) {
        if dm.dir && sm.dir {
            // merging folders: item by item
            return Ok(false);
        }
        match conflict(cx, sides, src, dst, sm, dm)? {
            None => {
                cx.skip_bytes(sm.size, 1);
                return Ok(true);
            }
            // in one step, or the old one set aside until the new one is there
            Some(t) if t == dst && !dm.dir && !sm.dir => {
                cx.step(Step::Rename);
                cx.p().current = name_of(src);
                if sides.place(src, dst, true).is_err() {
                    return Ok(false);
                }
                cx.free(sm.size, false);
                let mut p = cx.p();
                p.done_files += 1;
                p.moved.push((src.to_path_buf(), target));
                return Ok(true);
            }
            Some(t) if t == dst => {
                if let Err(e) = if dm.dir { sides.remove_tree(dst) } else { sides.remove(dst, false) } {
                    cx.error(dst, describe(&e));
                    return Ok(true);
                }
            }
            Some(t) => target = t,
        }
    }
    cx.step(Step::Rename);
    cx.p().current = name_of(src);
    match sides.rename(src, &target) {
        Ok(()) => {
            cx.free(if sm.dir { 0 } else { sm.size }, false);
            let mut p = cx.p();
            p.done_files += 1;
            p.moved.push((src.to_path_buf(), target));
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}

/// What to do about an existing target: the path to write, or None to skip.
fn conflict(cx: &mut Ctx, sides: &Sides, src: &Path, dst: &Path, sm: Meta, dm: Meta) -> R<Option<PathBuf>> {
    let info = ConflictInfo { src: src.to_path_buf(), dst: dst.to_path_buf(), src_size: sm.size, src_mtime: sm.mtime, dst_size: dm.size, dst_mtime: dm.mtime };
    Ok(match cx.ask(info)? {
        Answer::Overwrite => Some(dst.to_path_buf()),
        Answer::Skip => None,
        Answer::Rename => Some(sides.unique(dst.parent().unwrap_or(Path::new("/")), &name_of(dst))),
        Answer::Newer => (sm.mtime > dm.mtime).then(|| dst.to_path_buf()),
    })
}

fn skip_tree(cx: &mut Ctx, sides: &Sides, p: &Path, m: Meta) {
    if !m.dir {
        cx.skip_bytes(m.size, 1);
        return;
    }
    let mut stack = vec![p.to_path_buf()];
    let (mut b, mut f) = (0, 1);
    while let Some(d) = stack.pop() {
        for (n, km) in sides.children(&d).unwrap_or_default() {
            f += 1;
            if km.dir {
                if !km.link {
                    stack.push(d.join(n));
                }
            } else {
                b += km.size;
            }
        }
    }
    cx.skip_bytes(b, f);
}

fn copy_tree(cx: &mut Ctx, sides: &mut Sides, src: &Path, dst: &Path, sm: Meta, top: bool) -> R<bool> {
    if cx.lost {
        cx.checkpoint(0)?;
        left_out(cx, src, dst, None);
        return Ok(false);
    }
    let Some(before) = cx.enter(src, sm.dir, sm.size) else { return Ok(false) };
    // into a folder that was there already, on the same server: still a rename each
    let stays = || cx.job.files.lock().unwrap().skips_below(src);
    if !top && cx.job.spec.op == Op::Move && same_server(src, dst) && !(sm.dir && stays()) && !cx.no_renames && sides.meta(dst).is_err() {
        if sides.rename(src, dst).is_ok() {
            cx.free(if sm.dir { 0 } else { sm.size }, false);
            {
                let mut p = cx.p();
                p.done_files += 1;
                p.moved.push((src.to_path_buf(), dst.to_path_buf()));
            }
            cx.leave(src, dst, sm.dir, true, before);
            if sm.dir {
                cx.job.files.lock().unwrap().set_below(src, FileState::Done);
            }
            return Ok(true);
        }
        // refused (another share): not asked again for every file
        cx.no_renames = true;
    }
    let ok = copy_item(cx, sides, src, dst, sm, top)?;
    if ok {
        cx.note_copied(src, super::Seen { size: sm.size, mtime: sm.mtime, dir: sm.dir });
    }
    cx.leave(src, dst, sm.dir, ok, before);
    Ok(ok)
}

fn copy_item(cx: &mut Ctx, sides: &mut Sides, src: &Path, dst: &Path, sm: Meta, top: bool) -> R<bool> {
    cx.checkpoint(0)?;
    if sm.dir {
        if sm.link {
            cx.error(src, tr("A link to a folder is not followed").into());
            cx.p().done_files += 1;
            return Ok(false);
        }
        let existed = match there(cx, sides, src, dst)? {
            Ok(dm) if dm.dir => true,
            Ok(dm) => match conflict(cx, sides, src, dst, sm, dm)? {
                None => {
                    skip_tree(cx, sides, src, sm);
                    return Ok(false);
                }
                Some(t) if t == dst => {
                    if let Err(e) = sides.remove(dst, false) {
                        cx.error(dst, describe(&e));
                        return Ok(false);
                    }
                    false
                }
                Some(t) => return copy_tree(cx, sides, src, &t, sm, top),
            },
            Err(_) => false,
        };
        if !existed {
            if let Err(e) = on_server(cx, sides, [src, dst], |s| s.mkdir(dst)) {
                cx.error(dst, describe(&e));
                return Ok(false);
            }
            if top {
                cx.p().created.push(dst.to_path_buf());
            }
        }
        let (mut kids, bad) = match on_server(cx, sides, [src, dst], |s| s.children_and_bad(src)) {
            Ok(k) => k,
            Err(e) => {
                cx.error(src, describe(&e));
                return Ok(false);
            }
        };
        let mut all = bad.is_empty();
        // left out of a move without a word, they would go with their folder
        for (p, e) in &bad {
            cx.error(p, describe(e));
        }
        kids.sort_by(|a, b| crate::fsx::natural_cmp(&a.0, &b.0).then_with(|| a.0.cmp(&b.0)));
        for (n, km) in kids {
            all &= copy_tree(cx, sides, &src.join(&n), &dst.join(&n), km, false)?;
        }
        sides.set_times(dst, &sm);
        cx.p().done_files += 1;
        return Ok(all);
    }
    let existed_before = there(cx, sides, src, dst)?.ok();
    let target = match existed_before {
        Some(dm) => match conflict(cx, sides, src, dst, sm, dm)? {
            None => {
                cx.skip_bytes(sm.size, 1);
                return Ok(false);
            }
            Some(t) if t == dst && dm.dir => {
                cx.error(dst, tr("A folder of that name is in the way").into());
                cx.skip_bytes(sm.size, 1);
                return Ok(false);
            }
            Some(t) => t,
        },
        None => dst.to_path_buf(),
    };
    let over = existed_before.is_some() && target == dst;
    let done = copy_file(cx, sides, src, &target, sm, over)?;
    if done == Some(false) && top {
        let landed = cx.landed.clone();
        cx.p().created.push(landed);
    }
    Ok(done.is_some())
}

/// What is at `dst`, if anything.
fn there(cx: &mut Ctx, sides: &mut Sides, src: &Path, dst: &Path) -> R<io::Result<Meta>> {
    Ok(on_server(cx, sides, [src, dst], |s| s.meta(dst)))
}

/// Whether it replaced something; none when it was not copied.
fn copy_file(cx: &mut Ctx, sides: &mut Sides, src: &Path, dst: &Path, sm: Meta, mut over: bool) -> R<Option<bool>> {
    {
        let mut p = cx.p();
        p.step = Step::Work;
        p.current = name_of(src);
        p.cur_size = sm.size;
        p.cur_done = 0;
    }
    let part = part_of(dst);
    let mut tries = if copy_on_server(cx, sides, src, &part)? { TRIES } else { 0 };
    while tries < TRIES {
        tries += 1;
        let before = cx.p().done_bytes;
        match copy_once(cx, sides, src, &part, sm)? {
            Ok(()) => break,
            Err(e) => {
                let _ = sides.remove(&part, false);
                // back to where the file started, for the next try or the totals
                {
                    let mut p = cx.p();
                    p.done_bytes = before;
                    p.cur_done = 0;
                }
                if tries >= TRIES || !remote::retryable(&e) {
                    cx.free(sm.size, false);
                }
                if tries < TRIES && remote::retryable(&e) {
                    if let Err(e) = open_again(cx, sides, [src, dst]) {
                        cx.error(src, describe(&e));
                        return Ok(None);
                    }
                    continue;
                }
                // every try has broken the connection: the server is gone
                cx.lost |= remote::retryable(&e);
                cx.error(src, describe(&e));
                cx.p().done_files += 1;
                return Ok(None);
            }
        }
    }
    if cx.job.spec.verify {
        cx.p().status = Status::Verifying;
        let before = cx.p().verify_bytes;
        // the original and the copy each count half of the file's verification
        let same = match (hash(cx, sides, src, 0), hash(cx, sides, &part, sm.size)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        {
            let mut p = cx.p();
            p.status = Status::Running;
            p.verify_bytes = before + sm.size;
        }
        if cx.job.cancel.load(Ordering::SeqCst) {
            let _ = sides.remove(&part, false);
            return Err(Stop::Cancelled);
        }
        if !same {
            let _ = sides.remove(&part, false);
            cx.error(src, tr("Verification failed: the copy differs from the original").into());
            cx.p().done_files += 1;
            return Ok(None);
        }
    }
    let mut target = dst.to_path_buf();
    while let Err(e) = sides.place(&part, &target, over) {
        // something has come there meanwhile: asked about, never replaced unasked
        let answer = match sides.meta(&target) {
            Ok(dm) if !over && !dm.dir => conflict(cx, sides, src, &target, sm, dm),
            _ => {
                let _ = sides.remove(&part, false);
                cx.error(&target, describe(&e));
                cx.p().done_files += 1;
                return Ok(None);
            }
        };
        match answer {
            Ok(Some(t)) => {
                over = t == target;
                target = t;
            }
            Ok(None) => {
                let _ = sides.remove(&part, false);
                let mut p = cx.p();
                p.done_files += 1;
                p.skipped += 1;
                return Ok(None);
            }
            Err(stop) => {
                let _ = sides.remove(&part, false);
                return Err(stop);
            }
        }
    }
    sides.set_times(&target, &sm);
    cx.landed = target;
    cx.p().done_files += 1;
    Ok(Some(over))
}

/// A copy within one server done by the server itself, the data never crossing the network
/// (SMB copychunk; on btrfs a clone, a few seconds for any size). True: `part` holds the
/// copy. False: the server cannot (another share, an old server), nothing was left, the
/// usual copy follows.
fn copy_on_server(cx: &mut Ctx, sides: &Sides, src: &Path, part: &Path) -> R<bool> {
    let (Some((a, pa)), Some((b, pb))) = (crate::vfs::split(src), crate::vfs::split(part)) else { return Ok(false) };
    let Some(fs) = sides.fss.get(&a).filter(|_| a == b) else { return Ok(false) };
    let _ = fs.remove(&pb, false);
    let (mut last, mut stop) = (0u64, None);
    let r = fs.server_copy(&pa, &pb, &mut |done| {
        {
            let mut p = cx.p();
            p.step = Step::OnServer;
            p.done_bytes += done - last;
            p.cur_done = done;
        }
        last = done;
        match cx.checkpoint(0) {
            Ok(()) => true,
            Err(s) => {
                stop = Some(s);
                false
            }
        }
    });
    if r.is_ok() {
        return Ok(true);
    }
    {
        let mut p = cx.p();
        p.step = Step::Work;
        p.done_bytes -= last;
        p.cur_done = 0;
    }
    // a copy stopped half way leaves nothing behind
    let _ = fs.remove(&pb, false);
    match stop {
        Some(s) => Err(s),
        None => Ok(false),
    }
}

/// One attempt at the data of a file, into `part`.
fn copy_once(cx: &mut Ctx, sides: &Sides, src: &Path, part: &Path, sm: Meta) -> R<io::Result<()>> {
    let mut r = match sides.reader(src) {
        Ok(r) => r,
        Err(e) => return Ok(Err(e)),
    };
    let _ = sides.remove(part, false);
    let mut w = match sides.writer(part) {
        Ok(w) => w,
        Err(e) => return Ok(Err(e)),
    };
    let mut buf = Vec::with_capacity(BLOCK);
    let mut done = 0u64;
    loop {
        let n = match r.next_block(&mut buf) {
            Ok(n) => n,
            Err(e) => return Ok(Err(e)),
        };
        if n == 0 {
            break;
        }
        if let Err(e) = w.write_all(&buf[..n]) {
            return Ok(Err(e));
        }
        done += n as u64;
        {
            let mut p = cx.p();
            p.done_bytes += n as u64;
            p.cur_done = done;
        }
        if let Err(stop) = cx.checkpoint(n as u64) {
            drop(w);
            let _ = sides.remove(part, false);
            return Err(stop);
        }
    }
    cx.step(Step::Flush);
    if let Err(e) = w.finish() {
        return Ok(Err(e));
    }
    if done < sm.size {
        cx.free(sm.size - done, true);
    }
    Ok(Ok(()))
}

/// The xxh3 of a file, read for a verification (`from`: see `jobs::hash_file`).
fn hash(cx: &mut Ctx, sides: &Sides, p: &Path, from: u64) -> io::Result<u128> {
    let mut r = sides.reader(p)?;
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = Vec::with_capacity(BLOCK);
    let mut got = 0u64;
    loop {
        if cx.checkpoint(0).is_err() {
            return Err(io::Error::other("cancelled"));
        }
        let n = r.next_block(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        cx.verified(from, got, got + n as u64);
        got += n as u64;
    }
    Ok(h.digest128())
}

/// Deletes for good (a server has no trash).
pub(super) fn delete(cx: &mut Ctx) -> R<()> {
    let sources = cx.job.spec.sources.clone();
    let mut sides = Sides::default();
    for p in &sources {
        if let Err(e) = sides.ready(p) {
            cx.error(p, describe(&e));
            return Ok(());
        }
    }
    {
        let mut p = cx.p();
        p.total_files = sources.len() as u64;
        p.status = Status::Running;
    }
    for s in &sources {
        cx.checkpoint(0)?;
        cx.p().current = name_of(s);
        let r = on_server(cx, &mut sides, [s, s], |sides| match sides.meta(s)? {
            m if m.dir && !m.link => sides.remove_tree(s),
            m => sides.remove(s, m.dir),
        });
        if let Err(e) = r {
            cx.error(s, describe(&e));
        }
        if cx.lost {
            // the rest would wait for the server one by one
            return Ok(());
        }
        cx.p().done_files += 1;
    }
    Ok(())
}
