//! The FUSE bridge: every file and folder of a connection gets a real local path,
//! `$XDG_RUNTIME_DIR/ryfile/<connection>/…`, as Dolphin's kio-fuse gives KIO's. It is for
//! what cannot read through ryfile's own clients: a terminal in an SMB share or on a phone,
//! an application opening a file on a server where it is (and saving it back there).
//!
//! Pure Rust (fuser, mounted through fusermount3): nothing of libfuse at build or run time.
//! Where /dev/fuse or fusermount3 are missing the bridge is simply not there, and callers do
//! what they did before (a terminal needs a system mount; a file is fetched first).
//!
//! One mount per connection, made on first need by the process that holds the connections
//! (the ryfile in memory, so mounts outlive its windows) and served on threads of its own
//! over a connection of its own: a long read never holds up the folder on screen. It is let
//! go on Disconnect, when the connection is changed or deleted, and when the process ends
//! (a mount left by a process that crashed is found dead, ENOTCONN, and cleared first).
//!
//! Reads stream through the client's reader, with seeks and a read-ahead that grows while
//! the reading goes on in order. Writes land in a private temp file (0600, unlinked at
//! once) and are uploaded through a new writer when the file is flushed, synced or closed.
//! Attributes and listings are kept for a couple of seconds: `ls` in a terminal is quick and
//! changes made elsewhere still show up.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fuser::{
    Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo, InitFlags, KernelConfig, LockOwner, MountOption, OpenFlags,
    RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow, WriteFlags,
};

use crate::remote::{self, Entry, Fs, errno};

/// How long the kernel keeps an answer (an entry, attributes).
const TTL: Duration = Duration::from_secs(1);
/// How long the bridge keeps a listing or a file's facts before asking the server again.
const CACHE_TTL: Duration = Duration::from_secs(2);
const ROOT: u64 = 1;
/// The read-ahead: from this, doubled while the reads follow each other, up to READ_MAX.
const READ_MIN: usize = 128 << 10;
const READ_MAX: usize = 4 << 20;
const BLOCK: u32 = 128 << 10;
/// The free space told when the server does not tell it: enough that no program refuses
/// to write there.
const UNKNOWN_SPACE: u64 = 1 << 44;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The errno a failed request answers with.
pub fn errno_of(e: &io::Error) -> i32 {
    if let Some(n) = e.raw_os_error().filter(|n| *n > 0) {
        return n;
    }
    use crate::rcore::error_codes as codes;
    match crate::rcore::fsops::io_code(e) {
        codes::REMOTE_UNREACHABLE => return if e.kind() == io::ErrorKind::TimedOut { libc::ETIMEDOUT } else { libc::EIO },
        codes::PAYLOAD_TOO_LARGE => return libc::EFBIG,
        codes::REMOTE_AUTH_FAILED | codes::DEVICE_LOCKED => return libc::EACCES,
        _ => {}
    }
    use io::ErrorKind as K;
    match e.kind() {
        K::NotFound => libc::ENOENT,
        K::PermissionDenied => libc::EACCES,
        K::AlreadyExists => libc::EEXIST,
        K::TimedOut => libc::ETIMEDOUT,
        K::Unsupported => libc::EOPNOTSUPP,
        K::InvalidInput | K::InvalidFilename => libc::EINVAL,
        K::DirectoryNotEmpty => libc::ENOTEMPTY,
        K::IsADirectory => libc::EISDIR,
        K::NotADirectory => libc::ENOTDIR,
        K::StorageFull => libc::ENOSPC,
        K::QuotaExceeded => libc::EDQUOT,
        K::ReadOnlyFilesystem => libc::EROFS,
        K::FileTooLarge => libc::EFBIG,
        K::CrossesDevices => libc::EXDEV,
        K::ResourceBusy => libc::EBUSY,
        K::Interrupted => libc::EINTR,
        K::WouldBlock => libc::EAGAIN,
        K::OutOfMemory => libc::ENOMEM,
        _ => libc::EIO,
    }
}

fn fail(e: &io::Error) -> Errno {
    Errno::from_i32(errno_of(e))
}

/// The permission bits shown for a server's item: its own when it has them, the usual ones
/// otherwise; always readable (and a folder enterable) by its owner, the user.
pub fn perm_of(mode: u32, dir: bool) -> u16 {
    let mut perm = (mode & 0o777) as u16;
    if perm == 0 {
        perm = if dir { 0o755 } else { 0o644 };
    }
    perm | if dir { 0o500 } else { 0o400 }
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn secs_of(t: TimeOrNow) -> i64 {
    match t {
        TimeOrNow::SpecificTime(t) => t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0),
        TimeOrNow::Now => now_secs(),
    }
}

// ---- inodes ----

struct Node {
    path: Vec<String>,
    lookups: u64,
    /// deleted, or replaced by a rename: its path names something else now
    gone: bool,
}

/// The inode numbers handed to the kernel, by path. A node lives while the kernel holds it
/// (lookups not yet forgotten); a rename moves the nodes below it along.
struct Nodes {
    by_ino: HashMap<u64, Node>,
    by_path: HashMap<Vec<String>, u64>,
    next: u64,
}

impl Nodes {
    fn new() -> Self {
        let mut n = Nodes { by_ino: HashMap::new(), by_path: HashMap::new(), next: ROOT + 1 };
        n.by_ino.insert(ROOT, Node { path: Vec::new(), lookups: 1, gone: false });
        n.by_path.insert(Vec::new(), ROOT);
        n
    }

    fn path(&self, ino: u64) -> Option<Vec<String>> {
        self.by_ino.get(&ino).filter(|n| !n.gone).map(|n| n.path.clone())
    }

    fn peek(&self, path: &[String]) -> Option<u64> {
        self.by_path.get(path).copied()
    }

    /// The node of `path`, made when needed, with one more lookup the kernel will forget.
    fn looked_up(&mut self, path: &[String]) -> u64 {
        if let Some(&ino) = self.by_path.get(path) {
            if let Some(n) = self.by_ino.get_mut(&ino) {
                n.lookups += 1;
            }
            return ino;
        }
        let ino = self.next;
        self.next += 1;
        self.by_ino.insert(ino, Node { path: path.to_vec(), lookups: 1, gone: false });
        self.by_path.insert(path.to_vec(), ino);
        ino
    }

    fn forget(&mut self, ino: u64, n: u64) {
        if ino == ROOT {
            return;
        }
        let Some(node) = self.by_ino.get_mut(&ino) else { return };
        node.lookups = node.lookups.saturating_sub(n);
        if node.lookups == 0 {
            let node = self.by_ino.remove(&ino).unwrap();
            if self.by_path.get(&node.path) == Some(&ino) {
                self.by_path.remove(&node.path);
            }
        }
    }

    /// `path` and everything below it no longer exist.
    fn removed(&mut self, path: &[String]) {
        let gone: Vec<u64> = self.by_ino.iter().filter(|(i, n)| **i != ROOT && n.path.starts_with(path)).map(|(i, _)| *i).collect();
        for ino in gone {
            let n = self.by_ino.get_mut(&ino).unwrap();
            n.gone = true;
            if self.by_path.get(&n.path) == Some(&ino) {
                self.by_path.remove(&n.path);
            }
        }
    }

    /// `from` is now `to` (what was at `to` is gone), with everything below it.
    fn renamed(&mut self, from: &[String], to: &[String]) {
        self.removed(to);
        let moved: Vec<u64> = self.by_ino.iter().filter(|(i, n)| **i != ROOT && !n.gone && n.path.starts_with(from)).map(|(i, _)| *i).collect();
        for ino in moved {
            let n = self.by_ino.get_mut(&ino).unwrap();
            if self.by_path.get(&n.path) == Some(&ino) {
                self.by_path.remove(&n.path);
            }
            let mut p = to.to_vec();
            p.extend_from_slice(&n.path[from.len()..]);
            n.path = p.clone();
            self.by_path.insert(p, ino);
        }
    }
}

/// The hidden name a file is uploaded under before it takes the place of `path`:
/// `.<name>.ryfile-part-<random>` in the same folder.
fn part_of(path: &[String]) -> Vec<String> {
    let rand =
        crate::conns::random_bytes::<6>().map(|b| b.iter().map(|x| format!("{x:02x}")).collect::<String>()).unwrap_or_else(|_| format!("{:x}", now_secs()));
    let (name, dir) = path.split_last().map(|(n, d)| (n.as_str(), d)).unwrap_or(("", &[]));
    let mut leaf = format!(".{name}.ryfile-part-{rand}");
    if leaf.len() > 250 {
        leaf = format!(".ryfile-part-{}-{rand}", std::process::id());
    }
    let mut p = dir.to_vec();
    p.push(leaf);
    p
}

/// The inode number a listing shows for a name the kernel has not looked up yet: stable,
/// and never one of the counted ones.
fn listed_ino(path: &[String]) -> u64 {
    let h = xxhash_rust::xxh3::xxh3_64(path.join("/").as_bytes());
    h | (1 << 63)
}

// ---- what is known of the server ----

#[derive(Default)]
struct Cache {
    /// a file's facts, or that it is not there
    stats: HashMap<Vec<String>, (Instant, Option<Entry>)>,
    dirs: HashMap<Vec<String>, (Instant, Arc<Vec<Entry>>)>,
}

impl Cache {
    /// Some(None): known not to be there.
    fn known(&self, path: &[String]) -> Option<Option<Entry>> {
        if let Some((t, e)) = self.stats.get(path)
            && t.elapsed() < CACHE_TTL
        {
            return Some(e.clone());
        }
        let (name, parent) = path.split_last()?;
        let (t, list) = self.dirs.get(parent)?;
        (t.elapsed() < CACHE_TTL).then(|| list.iter().find(|e| &e.name == name).cloned())
    }

    fn put(&mut self, path: Vec<String>, e: Option<Entry>) {
        if self.stats.len() > 8192 {
            self.stats.retain(|_, (t, _)| t.elapsed() < CACHE_TTL);
        }
        self.stats.insert(path, (Instant::now(), e));
    }

    fn put_dir(&mut self, path: Vec<String>, list: Arc<Vec<Entry>>) {
        if self.dirs.len() > 1024 {
            self.dirs.retain(|_, (t, _)| t.elapsed() < CACHE_TTL);
        }
        self.dirs.insert(path, (Instant::now(), list));
    }

    /// Forgets `path`, what is below it and its folder's listing.
    fn invalidate(&mut self, path: &[String]) {
        self.stats.retain(|p, _| !p.starts_with(path));
        self.dirs.retain(|p, _| !p.starts_with(path));
        if let Some((_, parent)) = path.split_last() {
            self.dirs.remove(parent);
            self.stats.remove(parent);
        }
    }
}

// ---- open files ----

#[derive(Default)]
struct Open {
    reader: Option<Box<dyn remote::Reader>>,
    /// where the reader is
    pos: u64,
    /// the read-ahead: `buf` holds the file from `buf_at` on; `eof` when it reaches the end
    buf: Vec<u8>,
    buf_at: u64,
    eof: bool,
    window: usize,
    /// where the last read ended (reads that follow each other grow the window)
    next: u64,
    /// the file being written, uploaded when it is flushed
    temp: Option<File>,
    dirty: bool,
    /// a time set while the file was being written: given to it after the upload
    mtime: Option<i64>,
}

struct Slot {
    ino: u64,
    write: bool,
    /// the temp file's size, while there is one (for the file's attributes)
    size: AtomicU64,
    has_temp: AtomicBool,
    open: Mutex<Open>,
}

impl Slot {
    fn new(ino: u64, write: bool) -> Self {
        Slot { ino, write, size: AtomicU64::new(0), has_temp: AtomicBool::new(false), open: Mutex::new(Open::default()) }
    }
}

struct DirItem {
    ino: u64,
    kind: FileType,
    name: String,
}

type Connector = Box<dyn Fn() -> io::Result<Box<dyn Fs>> + Send + Sync>;

/// One connection's files as a FUSE file system.
pub struct Bridge {
    connect: Connector,
    conn: Mutex<Option<Box<dyn Fs>>>,
    nodes: Mutex<Nodes>,
    cache: Mutex<Cache>,
    handles: Mutex<HashMap<u64, Arc<Slot>>>,
    dirs: Mutex<HashMap<u64, Arc<Vec<DirItem>>>>,
    next_fh: AtomicU64,
    next_temp: AtomicU64,
    uid: u32,
    gid: u32,
    started: i64,
    /// where the temp files of writes go
    spool: PathBuf,
    /// false once the kernel let go of the mount
    alive: Arc<AtomicBool>,
    /// a written file is rewritten where it is, not swapped in from a part (a phone)
    in_place: bool,
}

impl Bridge {
    fn new(connect: Connector, spool: PathBuf) -> Self {
        // SAFETY: no arguments
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        Bridge {
            connect,
            conn: Mutex::new(None),
            nodes: Mutex::new(Nodes::new()),
            cache: Mutex::new(Cache::default()),
            handles: Mutex::new(HashMap::new()),
            dirs: Mutex::new(HashMap::new()),
            next_fh: AtomicU64::new(1),
            next_temp: AtomicU64::new(0),
            uid,
            gid,
            started: now_secs(),
            spool,
            alive: Arc::new(AtomicBool::new(true)),
            in_place: false,
        }
    }

    /// Runs `f` on the bridge's connection, opened when needed; one that broke is opened
    /// again once.
    fn run<T>(&self, mut f: impl FnMut(&dyn Fs) -> io::Result<T>) -> io::Result<T> {
        let mut g = lock(&self.conn);
        for attempt in 0..2 {
            if g.is_none() {
                *g = Some((self.connect)()?);
            }
            match f(g.as_deref().unwrap()) {
                Err(e) if attempt == 0 && remote::retryable(&e) => *g = None,
                r => return r,
            }
        }
        unreachable!()
    }

    fn path(&self, ino: u64) -> io::Result<Vec<String>> {
        lock(&self.nodes).path(ino).ok_or_else(|| errno(libc::ENOENT))
    }

    fn child(&self, parent: u64, name: &OsStr) -> io::Result<Vec<String>> {
        let name = name.to_str().filter(|n| remote::plain_name(n)).ok_or_else(|| errno(libc::EINVAL))?;
        let mut p = self.path(parent)?;
        p.push(name.to_string());
        Ok(p)
    }

    fn slot(&self, fh: u64) -> io::Result<Arc<Slot>> {
        lock(&self.handles).get(&fh).cloned().ok_or_else(|| errno(libc::EBADF))
    }

    /// A handle of `ino` open for writing, if there is one.
    fn writing(&self, ino: u64) -> Option<Arc<Slot>> {
        lock(&self.handles).values().find(|s| s.ino == ino && s.write).cloned()
    }

    /// The size of `ino` being written, where a handle holds it in a temp file.
    fn open_size(&self, ino: u64) -> Option<u64> {
        lock(&self.handles).values().filter(|s| s.ino == ino && s.has_temp.load(Ordering::SeqCst)).map(|s| s.size.load(Ordering::SeqCst)).max()
    }

    fn invalidate(&self, path: &[String]) {
        lock(&self.cache).invalidate(path);
    }

    fn root_entry(&self) -> Entry {
        Entry { name: String::new(), kind: 'd', size: 0, mtime: self.started, mode: 0o755, link: false }
    }

    /// What is at `path`: from what was seen a moment ago, or from the server.
    fn entry(&self, path: &[String]) -> io::Result<Entry> {
        if path.is_empty() {
            return Ok(self.root_entry());
        }
        if let Some(k) = lock(&self.cache).known(path) {
            return k.ok_or_else(|| errno(libc::ENOENT));
        }
        match self.run(|fs| fs.stat(path)) {
            Ok(e) => {
                lock(&self.cache).put(path.to_vec(), Some(e.clone()));
                Ok(e)
            }
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                lock(&self.cache).put(path.to_vec(), None);
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    fn listing(&self, dir: &[String]) -> io::Result<Arc<Vec<Entry>>> {
        if let Some((t, l)) = lock(&self.cache).dirs.get(dir)
            && t.elapsed() < CACHE_TTL
        {
            return Ok(l.clone());
        }
        let list: Vec<Entry> = self.run(|fs| fs.list(dir))?.into_iter().filter(|e| remote::plain_name(&e.name)).collect();
        let list = Arc::new(list);
        let mut c = lock(&self.cache);
        for e in list.iter() {
            let mut p = dir.to_vec();
            p.push(e.name.clone());
            c.put(p, Some(e.clone()));
        }
        c.put_dir(dir.to_vec(), list.clone());
        Ok(list)
    }

    fn attr(&self, ino: u64, e: &Entry) -> FileAttr {
        let dir = e.is_dir();
        let mut size = e.size;
        // a share or a storage has no time of its own: the mount's
        let secs = if e.mtime > 0 { e.mtime } else { self.started };
        let mut t = UNIX_EPOCH + Duration::from_secs(secs as u64);
        if !dir && let Some(s) = self.open_size(ino) {
            size = s;
            t = SystemTime::now();
        }
        FileAttr {
            ino: INodeNo(ino),
            size,
            blocks: size.div_ceil(512),
            atime: t,
            mtime: t,
            ctime: t,
            crtime: t,
            kind: if dir { FileType::Directory } else { FileType::RegularFile },
            perm: perm_of(e.mode, dir),
            nlink: if dir { 2 } else { 1 },
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            flags: 0,
            blksize: BLOCK,
        }
    }

    /// A temp file for a write: private, and unlinked at once (nothing is left behind).
    fn temp(&self) -> io::Result<File> {
        if !self.spool.is_dir() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.spool)?;
        }
        loop {
            let n = self.next_temp.fetch_add(1, Ordering::SeqCst);
            let p = self.spool.join(format!("{n}"));
            match std::fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&p) {
                Ok(f) => {
                    let _ = std::fs::remove_file(&p);
                    return Ok(f);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// The handle's temp file, with the file's content as it is on the server.
    fn ensure_temp(&self, s: &Slot, o: &mut Open, path: &[String]) -> io::Result<()> {
        if o.temp.is_some() {
            return Ok(());
        }
        let f = self.temp()?;
        for attempt in 0..2 {
            f.set_len(0)?;
            let r = self.run(|fs| fs.reader(path)).and_then(|mut r| io::copy(&mut *r, &mut &f));
            match r {
                Ok(_) => break,
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => break,
                Err(e) if attempt == 0 && remote::retryable(&e) => {}
                Err(e) => return Err(e),
            }
        }
        s.size.store(f.metadata()?.len(), Ordering::SeqCst);
        s.has_temp.store(true, Ordering::SeqCst);
        o.temp = Some(f);
        Ok(())
    }

    fn truncate_open(&self, s: &Slot, o: &mut Open, path: &[String], size: u64) -> io::Result<()> {
        if size == 0 && o.temp.is_none() {
            o.temp = Some(self.temp()?);
            s.has_temp.store(true, Ordering::SeqCst);
        } else {
            self.ensure_temp(s, o, path)?;
        }
        o.temp.as_ref().unwrap().set_len(size)?;
        s.size.store(size, Ordering::SeqCst);
        o.dirty = true;
        Ok(())
    }

    /// Sends the temp file `t` to `dest` through a new writer (one more try after the
    /// connection broke).
    fn send(&self, t: &File, dest: &[String]) -> io::Result<()> {
        let len = t.metadata()?.len();
        let mut result = Ok(());
        for attempt in 0..2 {
            result = self.run(|fs| fs.writer(dest, None)).and_then(|mut w| {
                let mut buf = vec![0u8; 1 << 20];
                let mut at = 0u64;
                while at < len {
                    let want = buf.len().min((len - at) as usize);
                    let n = t.read_at(&mut buf[..want], at)?;
                    if n == 0 {
                        break;
                    }
                    w.write_all(&buf[..n])?;
                    at += n as u64;
                }
                w.finish()
            });
            match &result {
                Err(e) if attempt == 0 && remote::retryable(e) => continue,
                _ => break,
            }
        }
        result
    }

    /// Sends the handle's temp file to the server in place of the file, never leaving it
    /// cut short: to a hidden part file beside it first, then put in its place in one step
    /// where the server can ([`remote::replace_file`], as transfers do). A failure removes
    /// the part and leaves the file as it was. Where a part cannot be swapped in (a phone)
    /// the file is rewritten where it is.
    fn upload(&self, s: &Slot, o: &mut Open) -> io::Result<()> {
        // deleted (or replaced) meanwhile: nothing to write back to
        let Ok(path) = self.path(s.ino) else {
            o.dirty = false;
            return Ok(());
        };
        // a handle of this file on the server could hold up its replacement
        o.reader = None;
        o.buf.clear();
        let t = o.temp.as_ref().ok_or_else(|| errno(libc::EBADF))?;
        let result = if self.in_place {
            self.send(t, &path)
        } else {
            let part = part_of(&path);
            let r = self.send(t, &part).and_then(|()| {
                self.run(|fs| match fs.stat(&path) {
                    // the part takes the original's permissions (a script stays executable);
                    // a server that refuses them does not lose the save for it
                    Ok(orig) => {
                        if orig.mode & 0o7777 != 0 {
                            let _ = fs.set_mode(&part, orig.mode & 0o7777);
                        }
                        remote::replace_file(fs, &part, &path, &std::cell::Cell::new(false))
                    }
                    Err(e) if e.raw_os_error() == Some(libc::ENOENT) => fs.rename(&part, &path),
                    Err(e) => Err(e),
                })
            });
            if r.is_err() {
                let _ = self.run(|fs| fs.remove(&part, false));
            }
            r
        };
        self.invalidate(&path);
        if let Err(e) = result {
            eprintln!("ryfile: a file written through the bridge could not be sent to the server: {}", crate::vfs::describe(&e));
            return Err(e);
        }
        o.dirty = false;
        if let Some(t) = o.mtime {
            let _ = self.run(|fs| {
                fs.set_mtime(&path, t);
                Ok(())
            });
        }
        Ok(())
    }

    /// Fills the read-ahead from `off` with up to `want` bytes.
    fn fill(&self, o: &mut Open, path: &[String], off: u64, want: usize) -> io::Result<()> {
        o.buf.clear();
        if o.reader.is_none() {
            o.reader = Some(self.run(|fs| fs.reader(path))?);
            o.pos = 0;
        }
        let r = o.reader.as_mut().unwrap();
        if o.pos != off {
            r.seek(SeekFrom::Start(off))?;
            o.pos = off;
        }
        o.buf.resize(want, 0);
        let mut got = 0;
        while got < want {
            match r.read(&mut o.buf[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) => {
                    o.buf.clear();
                    o.pos = u64::MAX;
                    return Err(e);
                }
            }
        }
        o.buf.truncate(got);
        o.buf_at = off;
        o.pos = off + got as u64;
        o.eof = got < want;
        Ok(())
    }

    fn read_remote(&self, o: &mut Open, path: &[String], off: u64, size: usize) -> io::Result<Vec<u8>> {
        let end = off + size as u64;
        let buf_end = o.buf_at + o.buf.len() as u64;
        if off >= o.buf_at && (end <= buf_end || (o.eof && off <= buf_end)) && !(o.buf.is_empty() && !o.eof) {
            let from = (off - o.buf_at) as usize;
            let to = (end.min(buf_end) - o.buf_at) as usize;
            o.next = off + (to - from) as u64;
            return Ok(o.buf[from..to].to_vec());
        }
        o.window = if off == o.next && o.next > 0 { (o.window * 2).clamp(READ_MIN, READ_MAX) } else { READ_MIN };
        let want = o.window.max(size);
        for attempt in 0..2 {
            match self.fill(o, path, off, want) {
                Ok(()) => break,
                Err(e) if attempt == 0 && remote::retryable(&e) => o.reader = None,
                Err(e) => return Err(e),
            }
        }
        let n = size.min(o.buf.len());
        o.next = off + n as u64;
        Ok(o.buf[..n].to_vec())
    }

    // ---- the operations, as plain results ----

    fn do_lookup(&self, parent: u64, name: &OsStr) -> io::Result<FileAttr> {
        let path = self.child(parent, name).map_err(|_| errno(libc::ENOENT))?;
        let e = self.entry(&path)?;
        let ino = lock(&self.nodes).looked_up(&path);
        Ok(self.attr(ino, &e))
    }

    fn do_getattr(&self, ino: u64) -> io::Result<FileAttr> {
        let path = self.path(ino)?;
        let e = self.entry(&path)?;
        Ok(self.attr(ino, &e))
    }

    fn do_setattr(&self, ino: u64, mode: Option<u32>, size: Option<u64>, mtime: Option<i64>, fh: Option<u64>) -> io::Result<FileAttr> {
        let path = self.path(ino)?;
        // chmod: the server's where it has permissions (SFTP), let pass where it has none
        if let Some(mode) = mode {
            self.run(|fs| fs.set_mode(&path, mode & 0o7777))?;
            self.invalidate(&path);
        }
        if let Some(size) = size {
            let slot = fh.and_then(|f| self.slot(f).ok()).filter(|s| s.write).or_else(|| self.writing(ino));
            match slot {
                Some(s) => {
                    let mut o = lock(&s.open);
                    self.truncate_open(&s, &mut o, &path, size)?;
                }
                None if size == 0 => {
                    self.run(|fs| fs.writer(&path, None)?.finish())?;
                    self.invalidate(&path);
                }
                // cut to a size: the file comes here, is cut and goes back
                None => {
                    let s = Slot::new(ino, true);
                    let mut o = lock(&s.open);
                    self.truncate_open(&s, &mut o, &path, size)?;
                    self.upload(&s, &mut o)?;
                }
            }
        }
        if let Some(t) = mtime {
            let dirty = self.writing(ino).filter(|s| {
                let mut o = lock(&s.open);
                if o.dirty {
                    o.mtime = Some(t);
                }
                o.dirty
            });
            if dirty.is_none() {
                self.run(|fs| {
                    fs.set_mtime(&path, t);
                    Ok(())
                })?;
            }
            self.invalidate(&path);
        }
        self.do_getattr(ino)
    }

    fn add_handle(&self, slot: Slot) -> u64 {
        let fh = self.next_fh.fetch_add(1, Ordering::SeqCst);
        lock(&self.handles).insert(fh, Arc::new(slot));
        fh
    }

    fn do_open(&self, ino: u64, flags: i32) -> io::Result<u64> {
        let path = self.path(ino)?;
        let write = flags & libc::O_ACCMODE != libc::O_RDONLY;
        let slot = Slot::new(ino, write);
        {
            let mut o = lock(&slot.open);
            if write && flags & libc::O_TRUNC != 0 {
                o.temp = Some(self.temp()?);
                o.dirty = true;
                slot.has_temp.store(true, Ordering::SeqCst);
            } else if !write {
                // opened here, so a file that cannot be read says so at open()
                o.reader = Some(self.run(|fs| fs.reader(&path))?);
            }
        }
        if write && flags & libc::O_TRUNC != 0 {
            self.invalidate(&path);
        }
        Ok(self.add_handle(slot))
    }

    fn do_read(&self, fh: u64, off: u64, size: usize) -> io::Result<Vec<u8>> {
        let s = self.slot(fh)?;
        let mut o = lock(&s.open);
        if let Some(t) = &o.temp {
            let mut buf = vec![0u8; size];
            let mut got = 0;
            while got < size {
                match t.read_at(&mut buf[got..], off + got as u64)? {
                    0 => break,
                    n => got += n,
                }
            }
            buf.truncate(got);
            return Ok(buf);
        }
        let path = self.path(s.ino)?;
        self.read_remote(&mut o, &path, off, size)
    }

    fn do_write(&self, fh: u64, off: u64, data: &[u8]) -> io::Result<usize> {
        let s = self.slot(fh)?;
        if !s.write {
            return Err(errno(libc::EBADF));
        }
        let path = self.path(s.ino)?;
        let mut o = lock(&s.open);
        self.ensure_temp(&s, &mut o, &path)?;
        o.temp.as_ref().unwrap().write_all_at(data, off)?;
        o.dirty = true;
        s.size.fetch_max(off + data.len() as u64, Ordering::SeqCst);
        Ok(data.len())
    }

    fn do_flush(&self, fh: u64) -> io::Result<()> {
        let s = self.slot(fh)?;
        if !s.write {
            return Ok(());
        }
        let mut o = lock(&s.open);
        if o.dirty { self.upload(&s, &mut o) } else { Ok(()) }
    }

    fn do_release(&self, fh: u64) -> io::Result<()> {
        let Some(s) = lock(&self.handles).remove(&fh) else { return Ok(()) };
        let mut o = lock(&s.open);
        if s.write && o.dirty {
            return self.upload(&s, &mut o);
        }
        Ok(())
    }

    fn do_create(&self, parent: u64, name: &OsStr, mode: u32, flags: i32) -> io::Result<(FileAttr, u64)> {
        let path = self.child(parent, name)?;
        self.invalidate(&path);
        let found = match self.run(|fs| fs.stat(&path)) {
            Ok(e) => Some(e),
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => None,
            Err(e) => return Err(e),
        };
        match found {
            Some(_) if flags & libc::O_EXCL != 0 => Err(errno(libc::EEXIST)),
            Some(e) if e.is_dir() => Err(errno(libc::EISDIR)),
            // there after all (made elsewhere a moment ago): opened, not emptied
            Some(e) => {
                lock(&self.cache).put(path.clone(), Some(e));
                let ino = lock(&self.nodes).looked_up(&path);
                let fh = self.do_open(ino, flags)?;
                Ok((self.do_getattr(ino)?, fh))
            }
            None => {
                self.run(|fs| fs.writer(&path, None)?.finish())?;
                self.invalidate(&path);
                let e = Entry { name: path.last().cloned().unwrap_or_default(), kind: 'f', size: 0, mtime: now_secs(), mode: mode & 0o777, link: false };
                lock(&self.cache).put(path.clone(), Some(e.clone()));
                let ino = lock(&self.nodes).looked_up(&path);
                let slot = Slot::new(ino, flags & libc::O_ACCMODE != libc::O_RDONLY);
                lock(&slot.open).temp = Some(self.temp()?);
                slot.has_temp.store(true, Ordering::SeqCst);
                let fh = self.add_handle(slot);
                Ok((self.attr(ino, &e), fh))
            }
        }
    }

    fn do_mkdir(&self, parent: u64, name: &OsStr, mode: u32) -> io::Result<FileAttr> {
        let path = self.child(parent, name)?;
        self.run(|fs| fs.mkdir(&path))?;
        self.invalidate(&path);
        let e = Entry { name: path.last().cloned().unwrap_or_default(), kind: 'd', size: 0, mtime: now_secs(), mode: mode & 0o777, link: false };
        lock(&self.cache).put(path.clone(), Some(e.clone()));
        let ino = lock(&self.nodes).looked_up(&path);
        Ok(self.attr(ino, &e))
    }

    fn do_unlink(&self, parent: u64, name: &OsStr) -> io::Result<()> {
        let path = self.child(parent, name)?;
        let r = self.run(|fs| fs.remove(&path, false));
        self.invalidate(&path);
        r?;
        lock(&self.nodes).removed(&path);
        Ok(())
    }

    fn do_rmdir(&self, parent: u64, name: &OsStr) -> io::Result<()> {
        let path = self.child(parent, name)?;
        self.invalidate(&path);
        let e = self.entry(&path)?;
        if !e.is_dir() {
            return Err(errno(libc::ENOTDIR));
        }
        let r = self.run(|fs| {
            // a link to a folder goes, not what it leads to
            if e.link {
                return fs.remove(&path, false);
            }
            // some servers (a phone) delete a folder with all it holds: never here
            if fs.list(&path)?.iter().any(|c| remote::plain_name(&c.name)) {
                return Err(errno(libc::ENOTEMPTY));
            }
            fs.remove(&path, true)
        });
        self.invalidate(&path);
        r?;
        lock(&self.nodes).removed(&path);
        Ok(())
    }

    fn do_rename(&self, parent: u64, name: &OsStr, newparent: u64, newname: &OsStr, flags: RenameFlags) -> io::Result<()> {
        if flags.contains(RenameFlags::RENAME_EXCHANGE) || flags.contains(RenameFlags::RENAME_WHITEOUT) {
            return Err(errno(libc::EINVAL));
        }
        let from = self.child(parent, name)?;
        let to = self.child(newparent, newname)?;
        if from == to {
            return Ok(());
        }
        if to.starts_with(&from) {
            return Err(errno(libc::EINVAL));
        }
        let noreplace = flags.contains(RenameFlags::RENAME_NOREPLACE);
        let r = self.run(|fs| {
            if noreplace {
                return fs.rename(&from, &to);
            }
            let src = fs.stat(&from)?;
            match fs.stat(&to) {
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => fs.rename(&from, &to),
                Err(e) => Err(e),
                Ok(dst) if dst.is_dir() => {
                    if !src.is_dir() {
                        Err(errno(libc::EISDIR))
                    } else if fs.list(&to)?.iter().any(|c| remote::plain_name(&c.name)) {
                        Err(errno(libc::ENOTEMPTY))
                    } else {
                        fs.remove(&to, true)?;
                        fs.rename(&from, &to)
                    }
                }
                Ok(_) if src.is_dir() => Err(errno(libc::ENOTDIR)),
                // a file over a file, as an editor saves: in one step where the server can
                Ok(_) => remote::replace_file(fs, &from, &to, &std::cell::Cell::new(false)),
            }
        });
        self.invalidate(&from);
        self.invalidate(&to);
        r?;
        lock(&self.nodes).renamed(&from, &to);
        Ok(())
    }

    fn do_opendir(&self, ino: u64) -> io::Result<u64> {
        let path = self.path(ino)?;
        let list = self.listing(&path)?;
        let nodes = lock(&self.nodes);
        let up = path.split_last().and_then(|(_, p)| nodes.peek(p)).unwrap_or(ROOT);
        let mut items = vec![DirItem { ino, kind: FileType::Directory, name: ".".into() }, DirItem { ino: up, kind: FileType::Directory, name: "..".into() }];
        for e in list.iter() {
            let mut p = path.clone();
            p.push(e.name.clone());
            let ino = nodes.peek(&p).unwrap_or_else(|| listed_ino(&p));
            items.push(DirItem { ino, kind: if e.is_dir() { FileType::Directory } else { FileType::RegularFile }, name: e.name.clone() });
        }
        drop(nodes);
        let fh = self.next_fh.fetch_add(1, Ordering::SeqCst);
        lock(&self.dirs).insert(fh, Arc::new(items));
        Ok(fh)
    }

    fn do_statfs(&self, ino: u64) -> (u64, u64) {
        let path = self.path(ino).unwrap_or_default();
        self.run(|fs| Ok(fs.space(&path))).ok().flatten().filter(|(_, total)| *total > 0).unwrap_or((UNKNOWN_SPACE, UNKNOWN_SPACE))
    }
}

impl Filesystem for Bridge {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> io::Result<()> {
        // open(O_TRUNC) comes as one request: a file rewritten is uploaded once
        let _ = config.add_capabilities(InitFlags::FUSE_ATOMIC_O_TRUNC);
        let _ = config.set_max_readahead(1 << 20);
        let _ = config.set_max_write(1 << 20);
        Ok(())
    }

    fn destroy(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        match self.do_lookup(parent.0, name) {
            Ok(a) => reply.entry(&TTL, &a, Generation(0)),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn forget(&self, _req: &Request, ino: INodeNo, nlookup: u64) {
        lock(&self.nodes).forget(ino.0, nlookup);
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.do_getattr(ino.0) {
            Ok(a) => reply.attr(&TTL, &a),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        // the owner is the server's: a change of it is let pass
        match self.do_setattr(ino.0, mode, size, mtime.map(secs_of), fh.map(|f| f.0)) {
            Ok(a) => reply.attr(&TTL, &a),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn mkdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, mode: u32, umask: u32, _owner: fuser::Owner, reply: ReplyEntry) {
        match self.do_mkdir(parent.0, name, mode & !umask) {
            Ok(a) => reply.entry(&TTL, &a, Generation(0)),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        match self.do_unlink(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        match self.do_rmdir(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        _owner: Option<fuser::Owner>,
        reply: ReplyEmpty,
    ) {
        match self.do_rename(parent.0, name, newparent.0, newname, flags) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, _kill_suid_gid: bool, reply: ReplyOpen) {
        match self.do_open(ino.0, flags.0) {
            Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn read(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, offset: u64, size: u32, _flags: OpenFlags, _lock_owner: Option<LockOwner>, reply: ReplyData) {
        match self.do_read(fh.0, offset, size as usize) {
            Ok(d) => reply.data(&d),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        match self.do_write(fh.0, offset, data) {
            Ok(n) => reply.written(n as u32),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn flush(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, _lock_owner: LockOwner, reply: ReplyEmpty) {
        match self.do_flush(fh.0) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn release(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, _flags: OpenFlags, _lock_owner: Option<LockOwner>, _flush: bool, reply: ReplyEmpty) {
        match self.do_release(fh.0) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn fsync(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, _datasync: bool, reply: ReplyEmpty) {
        match self.do_flush(fh.0) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        match self.do_opendir(ino.0) {
            Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
            Err(e) => reply.error(fail(&e)),
        }
    }

    fn readdir(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, offset: u64, mut reply: ReplyDirectory) {
        let Some(items) = lock(&self.dirs).get(&fh.0).cloned() else {
            reply.error(Errno::from_i32(libc::EBADF));
            return;
        };
        for (i, it) in items.iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(it.ino), i as u64 + 1, it.kind, &it.name) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, _flags: OpenFlags, reply: ReplyEmpty) {
        lock(&self.dirs).remove(&fh.0);
        reply.ok();
    }

    fn fsyncdir(&self, _req: &Request, _ino: INodeNo, _fh: FileHandle, _datasync: bool, reply: ReplyEmpty) {
        reply.ok();
    }

    fn statfs(&self, _req: &Request, ino: INodeNo, reply: ReplyStatfs) {
        let (free, total) = self.do_statfs(ino.0);
        let b = 4096u64;
        reply.statfs(total / b, free / b, free / b, 0, 0, b as u32, 255, b as u32);
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        flags: i32,
        _kill_suid_gid: bool,
        _owner: fuser::Owner,
        reply: ReplyCreate,
    ) {
        match self.do_create(parent.0, name, mode & !umask, flags) {
            Ok((a, fh)) => reply.created(&TTL, &a, Generation(0), FileHandle(fh), FopenFlags::empty()),
            Err(e) => reply.error(fail(&e)),
        }
    }
}

// ---- the mounts of this process ----

struct Mounted {
    dir: PathBuf,
    /// None: another ryfile serves this mount; it is used, never unmounted, from here
    session: Option<fuser::BackgroundSession>,
    alive: Arc<AtomicBool>,
}

type MountSlot = Arc<Mutex<Option<Mounted>>>;

fn mounts() -> &'static Mutex<HashMap<String, MountSlot>> {
    static M: OnceLock<Mutex<HashMap<String, MountSlot>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

/// fusermount3 (or fusermount), the setuid helper that mounts for the user.
fn helper() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    for name in ["fusermount3", "fusermount"] {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Whether this computer can bridge at all: /dev/fuse and fusermount3 are there.
/// RYFILE_NO_FUSE=1 turns the bridge off.
pub fn available() -> bool {
    static A: OnceLock<bool> = OnceLock::new();
    *A.get_or_init(|| {
        std::env::var_os("RYFILE_NO_FUSE").is_none_or(|v| v.is_empty() || v == "0")
            && std::fs::OpenOptions::new().read(true).write(true).open("/dev/fuse").is_ok()
            && helper().is_some()
    })
}

/// `$XDG_RUNTIME_DIR/ryfile`, the user's own (0700).
fn base_dir() -> Option<PathBuf> {
    let run = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute())?;
    Some(run.join("ryfile"))
}

/// A connection's name as a folder name: what is not a plain character becomes `_`.
pub fn dir_name(name: &str) -> String {
    let s: String = name.trim().chars().map(|c| if c.is_alphanumeric() || " -_.@+,()".contains(c) { c } else { '_' }).collect();
    let s = s.trim_start_matches('.').trim().to_string();
    s.chars().take(80).collect()
}

/// Where a connection is mounted: its name, or its name and id when another connection has
/// the same name (or the name is no use as a folder's).
fn mount_point(id: &str) -> Option<PathBuf> {
    let c = crate::vfs::connection(id)?;
    let name = dir_name(&c.name);
    let all: Vec<_> = crate::vfs::connections().into_iter().chain(crate::vfs::mtp_devices()).collect();
    let clash = all.iter().any(|o| o.id != c.id && dir_name(&o.name) == name);
    let leaf = if name.is_empty() || clash { format!("{}-{}", if name.is_empty() { "conn" } else { &name }, dir_name(id)) } else { name };
    Some(base_dir()?.join(leaf))
}

/// Whether `dir` is a FUSE mount point now.
fn is_fuse_mount(dir: &Path) -> bool {
    std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default().lines().any(|line| {
        let f: Vec<&str> = line.split(' ').collect();
        let Some(sep) = f.iter().position(|x| *x == "-") else { return false };
        f.get(sep + 1).is_some_and(|t| t.starts_with("fuse")) && f.get(4).is_some_and(|m| crate::trash::unescape_mount(m) == dir)
    })
}

/// Lazily unmounts what is at `dir` (a mount whose process is gone).
fn fusermount_u(dir: &Path) {
    if let Some(h) = helper() {
        let _ = std::process::Command::new(h)
            .args(["-u", "-q", "-z", "--"])
            .arg(dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// The folder of this process's temp files for writes; those of processes gone are removed.
fn spool() -> PathBuf {
    let base = crate::config::cache_dir().join("ryfile");
    static SWEPT: OnceLock<()> = OnceLock::new();
    SWEPT.get_or_init(|| {
        for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(pid) = n.strip_prefix("fuse-").filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                && !Path::new("/proc").join(pid).exists()
            {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    });
    base.join(format!("fuse-{}", std::process::id()))
}

fn make_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

fn mount(id: &str, dir: &Path) -> io::Result<Mounted> {
    make_dir(dir.parent().ok_or_else(|| errno(libc::EINVAL))?)?;
    match std::fs::metadata(dir) {
        // a mount whose process died: cleared first
        Err(e) if e.raw_os_error() == Some(libc::ENOTCONN) => fusermount_u(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        // served by another ryfile (a window of its own beside the one in memory)
        Ok(_) if is_fuse_mount(dir) => return Ok(Mounted { dir: dir.to_path_buf(), session: None, alive: Arc::new(AtomicBool::new(true)) }),
        Ok(_) => {}
    }
    make_dir(dir)?;
    let owned = id.to_string();
    let mut bridge = Bridge::new(Box::new(move || crate::vfs::connect(&owned)), spool());
    bridge.in_place = crate::vfs::connection(id).is_some_and(|c| c.kind == crate::conns::Kind::Mtp);
    // the server is reached now: one that cannot be is said at once, and nothing is mounted
    bridge.run(|_| Ok(()))?;
    let alive = bridge.alive.clone();
    let name = crate::vfs::connection(id).map(|c| c.uri()).unwrap_or_else(|| id.to_string());
    let mut cfg = fuser::Config::default();
    cfg.mount_options = vec![
        MountOption::FSName(name),
        MountOption::Subtype("ryfile".into()),
        MountOption::DefaultPermissions,
        MountOption::NoSuid,
        MountOption::NoDev,
        MountOption::NoAtime,
        MountOption::RW,
    ];
    cfg.n_threads = Some(4);
    cfg.clone_fd = true;
    let session = fuser::Session::new(bridge, dir, &cfg)?.spawn()?;
    watch_signals();
    Ok(Mounted { dir: dir.to_path_buf(), session: Some(session), alive })
}

/// The mount of connection `id`, made when needed. Blocking (it may connect to the server):
/// call it on a thread. None when the bridge cannot be had.
fn ensure(id: &str) -> Option<PathBuf> {
    let slot = lock(mounts()).entry(id.to_string()).or_default().clone();
    let mut g = lock(&slot);
    if let Some(m) = g.as_ref() {
        let ok = match m.session {
            Some(_) => m.alive.load(Ordering::SeqCst),
            None => std::fs::metadata(&m.dir).is_ok() && is_fuse_mount(&m.dir),
        };
        if ok {
            return Some(m.dir.clone());
        }
        // unmounted from outside, or its other process is gone
        if let Some(m) = g.take() {
            let dir = m.dir.clone();
            drop(m);
            if std::fs::metadata(&dir).err().and_then(|e| e.raw_os_error()) == Some(libc::ENOTCONN) {
                fusermount_u(&dir);
            }
        }
    }
    let dir = mount_point(id)?;
    match mount(id, &dir) {
        Ok(m) => {
            *g = Some(m);
            Some(dir)
        }
        Err(e) => {
            eprintln!("ryfile: cannot bridge {} at {}: {}", id, dir.display(), crate::vfs::describe(&e));
            None
        }
    }
}

/// The local path of a remote path (`/:<id>/…`) through the bridge, the connection mounted
/// when needed. Blocking: call it on a thread. None where the bridge cannot be had.
pub fn local(path: &Path) -> Option<PathBuf> {
    if !available() {
        return None;
    }
    let (id, parts) = crate::vfs::split(path)?;
    let mut p = ensure(&id)?;
    for part in &parts {
        p.push(part);
    }
    Some(p)
}

/// Lets go of a connection's mount (Disconnect, the connection changed or deleted), on a
/// thread: a terminal still inside it keeps it until it leaves (a lazy unmount).
pub fn unmount(id: &str) {
    let Some(slot) = lock(mounts()).remove(id) else { return };
    let Some(m) = lock(&slot).take() else { return };
    let _ = std::thread::Builder::new().name("ryfile-unmount".into()).spawn(move || {
        if let Some(s) = m.session {
            let _ = s.umount_and_join();
            let _ = std::fs::remove_dir(&m.dir);
        }
    });
}

/// Lets go of every mount of this process, at its end: quick, nothing waited for.
pub fn unmount_all() {
    let all: Vec<MountSlot> = lock(mounts()).drain().map(|(_, s)| s).collect();
    for slot in all {
        let Some(m) = lock(&slot).take() else { continue };
        if let Some(s) = m.session {
            fusermount_u(&m.dir);
            // the process ends: its threads go with it
            std::mem::forget(s);
            let _ = std::fs::remove_dir(&m.dir);
        }
    }
    let _ = std::fs::remove_dir_all(spool());
}

/// Unmounts everything when the process ends normally (dropped at the end of main).
pub struct ExitGuard;

impl Drop for ExitGuard {
    fn drop(&mut self) {
        unmount_all();
    }
}

static SIGNAL_PIPE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(sig: libc::c_int) {
    let b = sig as u8;
    // SAFETY: write(2) is async-signal-safe; the descriptor stays open for the process's life
    unsafe { libc::write(SIGNAL_PIPE.load(Ordering::Relaxed), (&b as *const u8).cast(), 1) };
}

/// SIGINT, SIGTERM and SIGHUP unmount first, then end the process as they would have: a
/// handler only writes to a pipe; a thread does the rest. Signals someone else handles or
/// ignores are left alone.
fn watch_signals() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let mut fds = [0i32; 2];
        // SAFETY: a pipe into a local array
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return;
        }
        SIGNAL_PIPE.store(fds[1], Ordering::SeqCst);
        let r = fds[0];
        let _ = std::thread::Builder::new().name("ryfile-signals".into()).spawn(move || {
            let mut b = 0u8;
            // SAFETY: reads one byte into a local
            while unsafe { libc::read(r, (&mut b as *mut u8).cast(), 1) } != 1 {}
            unmount_all();
            // SAFETY: back to the default action, then the signal again: the process ends as it would have
            unsafe {
                libc::signal(b as i32, libc::SIG_DFL);
                libc::raise(b as i32);
            }
        });
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: sigaction with zeroed structs, read first so another handler stays
            unsafe {
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(sig, std::ptr::null(), &mut old) != 0 || old.sa_sigaction != libc::SIG_DFL {
                    continue;
                }
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as *const () as usize;
                libc::sigemptyset(&mut sa.sa_mask);
                sa.sa_flags = libc::SA_RESTART;
                libc::sigaction(sig, &sa, std::ptr::null_mut());
            }
        }
    });
}

#[cfg(test)]
mod tests;
