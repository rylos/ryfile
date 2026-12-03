use super::*;
use std::collections::BTreeMap;
use std::io::Cursor;

/// A server in memory: files and folders by path. A rename never replaces (as `Fs` says);
/// removing a folder that holds something fails, unless `deep` (a phone deletes it all).
#[derive(Default)]
struct Tree {
    items: BTreeMap<Vec<String>, (bool, Vec<u8>, i64)>,
    deep: bool,
    /// requests made, for the tests that count them
    calls: Vec<String>,
    /// has a replace in one step (SMB, SFTP with posix-rename)
    atomic: bool,
    /// the connection breaks once this many bytes were written (in all)
    fail_after: Option<usize>,
    written: usize,
    /// the names writers were opened for
    written_to: Vec<String>,
    /// permission bits set (none: the server's default, 0 here)
    modes: BTreeMap<Vec<String>, u32>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Tree>>);

fn p(s: &str) -> Vec<String> {
    s.split('/').filter(|x| !x.is_empty()).map(String::from).collect()
}

impl Fake {
    fn file(&self, path: &str, data: &[u8]) {
        lock(&self.0).items.insert(p(path), (false, data.to_vec(), 1_000_000));
    }
    fn dir(&self, path: &str) {
        lock(&self.0).items.insert(p(path), (true, Vec::new(), 1_000_000));
    }
    fn data(&self, path: &str) -> Option<Vec<u8>> {
        lock(&self.0).items.get(&p(path)).map(|i| i.1.clone())
    }
    fn mtime(&self, path: &str) -> i64 {
        lock(&self.0).items.get(&p(path)).map(|i| i.2).unwrap_or(-1)
    }
    fn calls(&self, what: &str) -> usize {
        lock(&self.0).calls.iter().filter(|c| c.as_str() == what).count()
    }
    fn bridge(&self) -> Bridge {
        let f = self.clone();
        let spool = std::env::temp_dir().join(format!(
            "ryfile-bridge-test-{}-{}",
            std::process::id(),
            xxhash_rust::xxh3::xxh3_64(&crate::conns::random_bytes::<8>().unwrap())
        ));
        Bridge::new(Box::new(move || Ok(Box::new(f.clone()) as Box<dyn Fs>)), spool)
    }
}

struct FakeReader(Cursor<Vec<u8>>);

impl Read for FakeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
impl Seek for FakeReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}
impl remote::Reader for FakeReader {
    fn len(&self) -> u64 {
        self.0.get_ref().len() as u64
    }
    fn ident(&self) -> remote::Ident {
        remote::Ident::default()
    }
}

struct FakeWriter(Fake, Vec<String>);

impl Write for FakeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut t = lock(&self.0.0);
        t.written += buf.len();
        if t.fail_after.is_some_and(|n| t.written > n) {
            return Err(remote::lost(io::ErrorKind::ConnectionReset, "reset"));
        }
        drop(t);
        lock(&self.0.0).items.get_mut(&self.1).ok_or_else(|| errno(libc::ENOENT))?.1.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl remote::Writer for FakeWriter {
    fn finish(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
}

impl Fs for Fake {
    fn list(&self, dir: &[String]) -> io::Result<Vec<Entry>> {
        let mut t = lock(&self.0);
        t.calls.push("list".into());
        if !dir.is_empty() && !t.items.get(dir).is_some_and(|i| i.0) {
            return Err(errno(libc::ENOENT));
        }
        Ok(t.items
            .iter()
            .filter(|(k, _)| k.len() == dir.len() + 1 && k.starts_with(dir))
            .map(|(k, (d, data, m))| Entry {
                name: k.last().unwrap().clone(),
                kind: if *d { 'd' } else { 'f' },
                size: data.len() as u64,
                mtime: *m,
                mode: t.modes.get(k).copied().unwrap_or(0),
                link: false,
            })
            .collect())
    }
    fn stat(&self, path: &[String]) -> io::Result<Entry> {
        let mut t = lock(&self.0);
        t.calls.push("stat".into());
        let (d, data, m) = t.items.get(path).ok_or_else(|| errno(libc::ENOENT))?;
        let mode = t.modes.get(path).copied().unwrap_or(0);
        Ok(Entry { name: path.last().cloned().unwrap_or_default(), kind: if *d { 'd' } else { 'f' }, size: data.len() as u64, mtime: *m, mode, link: false })
    }
    fn reader(&self, path: &[String]) -> io::Result<Box<dyn remote::Reader>> {
        let mut t = lock(&self.0);
        t.calls.push("reader".into());
        match t.items.get(path) {
            Some((false, data, _)) => Ok(Box::new(FakeReader(Cursor::new(data.clone())))),
            Some(_) => Err(errno(libc::EISDIR)),
            None => Err(errno(libc::ENOENT)),
        }
    }
    fn writer(&self, path: &[String], at: Option<u64>) -> io::Result<Box<dyn remote::Writer>> {
        assert!(at.is_none());
        let mut t = lock(&self.0);
        t.calls.push("writer".into());
        t.written_to.push(path.last().cloned().unwrap_or_default());
        let (_, parent) = path.split_last().ok_or_else(|| errno(libc::EINVAL))?;
        if !parent.is_empty() && !t.items.get(parent).is_some_and(|i| i.0) {
            return Err(errno(libc::ENOENT));
        }
        if t.items.get(path).is_some_and(|i| i.0) {
            return Err(errno(libc::EISDIR));
        }
        // as SMB's overwrite and SFTP's truncate: emptied when opened
        t.items.insert(path.to_vec(), (false, Vec::new(), 2_000_000));
        Ok(Box::new(FakeWriter(self.clone(), path.to_vec())))
    }
    fn mkdir(&self, path: &[String]) -> io::Result<()> {
        let mut t = lock(&self.0);
        if t.items.contains_key(path) {
            return Err(errno(libc::EEXIST));
        }
        t.items.insert(path.to_vec(), (true, Vec::new(), 2_000_000));
        Ok(())
    }
    fn rename(&self, from: &[String], to: &[String]) -> io::Result<()> {
        let mut t = lock(&self.0);
        t.calls.push("rename".into());
        if t.items.contains_key(to) {
            return Err(errno(libc::EEXIST));
        }
        if !t.items.contains_key(from) {
            return Err(errno(libc::ENOENT));
        }
        let moved: Vec<Vec<String>> = t.items.keys().filter(|k| k.starts_with(from)).cloned().collect();
        for k in moved {
            let v = t.items.remove(&k).unwrap();
            let mut n = to.to_vec();
            n.extend_from_slice(&k[from.len()..]);
            if let Some(m) = t.modes.remove(&k) {
                t.modes.insert(n.clone(), m);
            }
            t.items.insert(n, v);
        }
        Ok(())
    }
    fn replace(&self, from: &[String], to: &[String]) -> io::Result<bool> {
        let mut t = lock(&self.0);
        if !t.atomic {
            return Ok(false);
        }
        t.calls.push("replace".into());
        let v = t.items.remove(from).ok_or_else(|| errno(libc::ENOENT))?;
        t.items.insert(to.to_vec(), v);
        match t.modes.remove(from) {
            Some(m) => t.modes.insert(to.to_vec(), m),
            None => t.modes.remove(to),
        };
        Ok(true)
    }
    fn remove(&self, path: &[String], dir: bool) -> io::Result<()> {
        let mut t = lock(&self.0);
        let item = t.items.get(path).ok_or_else(|| errno(libc::ENOENT))?;
        if item.0 != dir {
            return Err(errno(if dir { libc::ENOTDIR } else { libc::EISDIR }));
        }
        let inside = t.items.keys().any(|k| k.len() > path.len() && k.starts_with(path));
        if inside && !t.deep {
            return Err(errno(libc::ENOTEMPTY));
        }
        t.items.retain(|k, _| !k.starts_with(path));
        t.modes.retain(|k, _| !k.starts_with(path));
        Ok(())
    }
    fn space(&self, _: &[String]) -> Option<(u64, u64)> {
        Some((1 << 30, 1 << 32))
    }
    fn set_mode(&self, path: &[String], mode: u32) -> io::Result<()> {
        let mut t = lock(&self.0);
        if !t.items.contains_key(path) {
            return Err(errno(libc::ENOENT));
        }
        t.modes.insert(path.to_vec(), mode);
        Ok(())
    }
    fn set_mtime(&self, path: &[String], mtime: i64) {
        if let Some(i) = lock(&self.0).items.get_mut(path) {
            i.2 = mtime;
        }
    }
}

fn os(s: &str) -> &OsStr {
    OsStr::new(s)
}

/// The inode of a path, looked up from the root as the kernel would.
fn ino(b: &Bridge, path: &str) -> io::Result<u64> {
    let mut at = ROOT;
    for part in p(path) {
        let a = b.do_lookup(at, os(&part))?;
        at = a.ino.0;
    }
    Ok(at)
}

#[test]
fn errors_become_the_right_errno() {
    assert_eq!(errno_of(&errno(libc::ENOENT)), libc::ENOENT);
    assert_eq!(errno_of(&errno(libc::EACCES)), libc::EACCES);
    assert_eq!(errno_of(&io::Error::from(io::ErrorKind::NotFound)), libc::ENOENT);
    assert_eq!(errno_of(&io::Error::from(io::ErrorKind::PermissionDenied)), libc::EACCES);
    assert_eq!(errno_of(&io::Error::from(io::ErrorKind::AlreadyExists)), libc::EEXIST);
    assert_eq!(errno_of(&io::Error::from(io::ErrorKind::DirectoryNotEmpty)), libc::ENOTEMPTY);
    assert_eq!(errno_of(&io::Error::from(io::ErrorKind::Unsupported)), libc::EOPNOTSUPP);
    assert_eq!(errno_of(&io::Error::other("strange")), libc::EIO);
    // the connection's own errors: timed out, or a plain I/O error (never ENOTCONN, which
    // would read as the mount itself being dead)
    assert_eq!(errno_of(&remote::stalled(Duration::from_secs(60))), libc::ETIMEDOUT);
    assert_eq!(errno_of(&remote::lost(io::ErrorKind::ConnectionReset, "reset")), libc::EIO);
}

#[test]
fn permissions_are_the_servers_and_always_readable() {
    assert_eq!(perm_of(0, false), 0o644);
    assert_eq!(perm_of(0, true), 0o755);
    assert_eq!(perm_of(0o100755, false), 0o755);
    assert_eq!(perm_of(0o200, false), 0o600);
    assert_eq!(perm_of(0o444, false), 0o444);
    assert_eq!(perm_of(0o040000, true), 0o755);
    assert_eq!(perm_of(0o000300, true), 0o700);
}

#[test]
fn connection_names_become_folder_names() {
    assert_eq!(dir_name("NAS casa"), "NAS casa");
    assert_eq!(dir_name("srv01"), "srv01");
    assert_eq!(dir_name("a/b\\c:d"), "a_b_c_d");
    assert_eq!(dir_name("..hidden"), "hidden");
    assert_eq!(dir_name("  "), "");
}

#[test]
fn nodes_follow_renames_and_deletions() {
    let mut n = Nodes::new();
    let a = n.looked_up(&p("a"));
    let ab = n.looked_up(&p("a/b"));
    let c = n.looked_up(&p("c"));
    assert_eq!(n.looked_up(&p("a")), a, "the same path, the same inode");
    n.renamed(&p("a"), &p("c"));
    assert_eq!(n.path(a), Some(p("c")));
    assert_eq!(n.path(ab), Some(p("c/b")));
    assert_eq!(n.path(c), None, "what the rename replaced is gone");
    assert_eq!(n.peek(&p("c/b")), Some(ab));
    assert_eq!(n.peek(&p("a")), None);
    n.removed(&p("c"));
    assert_eq!(n.path(a), None);
    assert_eq!(n.path(ab), None);
    // forgotten as many times as looked up: let go
    n.forget(a, 1);
    assert!(n.by_ino.contains_key(&a));
    n.forget(a, 1);
    assert!(!n.by_ino.contains_key(&a));
    n.forget(ROOT, 100);
    assert_eq!(n.path(ROOT), Some(Vec::new()), "the root stays");
}

#[test]
fn listings_and_lookups_come_from_the_cache_for_a_moment() {
    let f = Fake::default();
    f.dir("d");
    f.file("d/x.txt", b"hello");
    let b = f.bridge();
    let d = ino(&b, "d").unwrap();
    let fh = b.do_opendir(d).unwrap();
    let names: Vec<String> = lock(&b.dirs)[&fh].iter().map(|i| i.name.clone()).collect();
    assert_eq!(names, vec![".", "..", "x.txt"]);
    let stats = f.calls("stat");
    // `ls -l`: each name of the listing looked up without asking the server
    let a = b.do_lookup(d, os("x.txt")).unwrap();
    assert_eq!(a.size, 5);
    assert_eq!(a.kind, FileType::RegularFile);
    assert_eq!(b.do_lookup(d, os("missing")).unwrap_err().raw_os_error(), Some(libc::ENOENT));
    assert_eq!(f.calls("stat"), stats);
    assert_eq!(f.calls("list"), 1);
    // a name that cannot be one is not there
    assert_eq!(b.do_lookup(d, os("..")).unwrap_err().raw_os_error(), Some(libc::ENOENT));
}

#[test]
fn reads_stream_with_seeks() {
    let f = Fake::default();
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    f.file("big.bin", &data);
    let b = f.bridge();
    let i = ino(&b, "big.bin").unwrap();
    let fh = b.do_open(i, libc::O_RDONLY).unwrap();
    // in order, as the kernel reads
    let mut got = Vec::new();
    let mut off = 0u64;
    loop {
        let d = b.do_read(fh, off, 131072).unwrap();
        if d.is_empty() {
            break;
        }
        off += d.len() as u64;
        got.extend_from_slice(&d);
    }
    assert_eq!(got, data);
    // out of order, past the end
    assert_eq!(b.do_read(fh, 1000, 10).unwrap(), &data[1000..1010]);
    assert_eq!(b.do_read(fh, 2_999_995, 100).unwrap(), &data[2_999_995..]);
    assert!(b.do_read(fh, 5_000_000, 100).unwrap().is_empty());
    assert_eq!(f.calls("reader"), 1, "one handle on the server for the open file");
    b.do_release(fh).unwrap();
    assert_eq!(f.calls("writer"), 0, "reading never writes");
}

#[test]
fn a_file_written_is_uploaded_when_flushed() {
    let f = Fake::default();
    f.file("a.txt", b"0123456789");
    let b = f.bridge();
    let i = ino(&b, "a.txt").unwrap();
    // a write in the middle: the file comes first, then goes back whole
    let fh = b.do_open(i, libc::O_RDWR).unwrap();
    b.do_write(fh, 3, b"abc").unwrap();
    assert_eq!(b.do_read(fh, 0, 100).unwrap(), b"012abc6789", "reads see the writes");
    assert_eq!(f.data("a.txt").unwrap(), b"0123456789", "nothing sent before the flush");
    assert_eq!(b.do_getattr(i).unwrap().size, 10);
    b.do_write(fh, 10, b"XY").unwrap();
    assert_eq!(b.do_getattr(i).unwrap().size, 12, "the size being written shows");
    b.do_flush(fh).unwrap();
    assert_eq!(f.data("a.txt").unwrap(), b"012abc6789XY");
    let writers = f.calls("writer");
    b.do_flush(fh).unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.calls("writer"), writers, "nothing new: not sent again");
    // opened to be rewritten (O_TRUNC): nothing fetched
    let readers = f.calls("reader");
    let fh = b.do_open(i, libc::O_WRONLY | libc::O_TRUNC).unwrap();
    b.do_write(fh, 0, b"new").unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.data("a.txt").unwrap(), b"new");
    assert_eq!(f.calls("reader"), readers);
    // emptied without a write
    let fh = b.do_open(i, libc::O_WRONLY | libc::O_TRUNC).unwrap();
    b.do_flush(fh).unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.data("a.txt").unwrap(), b"");
}

/// The names in the fake's root, to see that no part file was left behind.
fn names(f: &Fake) -> Vec<String> {
    lock(&f.0).items.keys().map(|k| k.join("/")).collect()
}

#[test]
fn a_failed_upload_leaves_the_file_as_it_was() {
    for atomic in [true, false] {
        let f = Fake::default();
        lock(&f.0).atomic = atomic;
        f.file("doc.txt", b"the original");
        let b = f.bridge();
        let i = ino(&b, "doc.txt").unwrap();
        let fh = b.do_open(i, libc::O_WRONLY | libc::O_TRUNC).unwrap();
        b.do_write(fh, 0, &vec![b'x'; 3 << 20]).unwrap();
        // the connection breaks halfway through, and again on the try after it
        lock(&f.0).fail_after = Some(1 << 20);
        let e = b.do_flush(fh).unwrap_err();
        assert_eq!(errno_of(&e), libc::EIO);
        assert_eq!(f.data("doc.txt").unwrap(), b"the original", "atomic: {atomic}");
        assert_eq!(names(&f), vec!["doc.txt"], "no part left behind (atomic: {atomic})");
        // the server back: the next flush sends it
        lock(&f.0).fail_after = None;
        b.do_flush(fh).unwrap();
        b.do_release(fh).unwrap();
        assert_eq!(f.data("doc.txt").unwrap(), vec![b'x'; 3 << 20]);
        assert_eq!(names(&f), vec!["doc.txt"]);
    }
}

#[test]
fn an_upload_goes_to_a_part_and_takes_the_files_place() {
    let f = Fake::default();
    lock(&f.0).atomic = true;
    f.file("a.txt", b"old");
    let b = f.bridge();
    let i = ino(&b, "a.txt").unwrap();
    let fh = b.do_open(i, libc::O_WRONLY | libc::O_TRUNC).unwrap();
    b.do_write(fh, 0, b"new").unwrap();
    b.do_setattr(i, None, None, Some(4_242), Some(fh)).unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.data("a.txt").unwrap(), b"new");
    assert_eq!(f.mtime("a.txt"), 4_242, "the time set while writing is kept");
    let to = lock(&f.0).written_to.clone();
    assert_eq!(to.len(), 1);
    assert!(to[0].starts_with(".a.txt.ryfile-part-"), "{to:?}");
    assert_eq!(f.calls("replace"), 1);
    assert_eq!(f.calls("rename"), 0, "in one step: nothing set aside");
    assert_eq!(names(&f), vec!["a.txt"]);
}

#[test]
fn an_edited_file_keeps_its_permissions() {
    for atomic in [true, false] {
        let f = Fake::default();
        lock(&f.0).atomic = atomic;
        f.file("run.sh", b"#!/bin/sh\n");
        lock(&f.0).modes.insert(p("run.sh"), 0o755);
        let b = f.bridge();
        let i = ino(&b, "run.sh").unwrap();
        let fh = b.do_open(i, libc::O_WRONLY | libc::O_APPEND).unwrap();
        b.do_write(fh, 10, b"echo hi\n").unwrap();
        b.do_release(fh).unwrap();
        assert_eq!(f.data("run.sh").unwrap(), b"#!/bin/sh\necho hi\n");
        assert_eq!(lock(&f.0).modes.get(&p("run.sh")), Some(&0o755), "atomic: {atomic}");
        // a new file keeps the server's default
        let (_, fh) = b.do_create(ROOT, os("new.txt"), 0o600, libc::O_WRONLY | libc::O_CREAT).unwrap();
        b.do_write(fh, 0, b"x").unwrap();
        b.do_release(fh).unwrap();
        assert_eq!(lock(&f.0).modes.get(&p("new.txt")), None);
        // chmod +x
        let n = ino(&b, "new.txt").unwrap();
        assert_eq!(b.do_setattr(n, Some(libc::S_IFREG | 0o755), None, None, None).unwrap().perm, 0o755);
        assert_eq!(lock(&f.0).modes.get(&p("new.txt")), Some(&0o755));
    }
}

#[test]
fn a_phone_is_written_in_place() {
    let f = Fake::default();
    f.file("a.txt", b"old");
    let mut b = f.bridge();
    b.in_place = true;
    let i = ino(&b, "a.txt").unwrap();
    let fh = b.do_open(i, libc::O_WRONLY | libc::O_TRUNC).unwrap();
    b.do_write(fh, 0, b"new").unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.data("a.txt").unwrap(), b"new");
    assert_eq!(lock(&f.0).written_to, vec!["a.txt"]);
}

#[test]
fn a_new_file_is_there_at_once_and_filled_when_closed() {
    let f = Fake::default();
    f.dir("d");
    let b = f.bridge();
    let d = ino(&b, "d").unwrap();
    let (a, fh) = b.do_create(d, os("n.txt"), 0o644, libc::O_WRONLY | libc::O_CREAT).unwrap();
    assert_eq!(f.data("d/n.txt").unwrap(), b"", "created on the server at once");
    assert_eq!(a.perm, 0o644);
    b.do_write(fh, 0, b"hello ").unwrap();
    b.do_write(fh, 6, b"world").unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.data("d/n.txt").unwrap(), b"hello world");
    // O_EXCL on what is there
    assert_eq!(b.do_create(d, os("n.txt"), 0o644, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL).unwrap_err().raw_os_error(), Some(libc::EEXIST));
    // made elsewhere meanwhile, the cache not knowing yet: opened, not emptied
    f.file("d/other.txt", b"keep");
    let (_, fh) = b.do_create(d, os("other.txt"), 0o644, libc::O_WRONLY | libc::O_CREAT).unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.data("d/other.txt").unwrap(), b"keep");
    assert_eq!(b.do_create(d, os("a/b"), 0o644, libc::O_WRONLY | libc::O_CREAT).unwrap_err().raw_os_error(), Some(libc::EINVAL));
}

#[test]
fn truncate_and_times() {
    let f = Fake::default();
    f.file("t.txt", b"0123456789");
    let b = f.bridge();
    let i = ino(&b, "t.txt").unwrap();
    // truncate(2) with nothing open
    assert_eq!(b.do_setattr(i, None, Some(4), None, None).unwrap().size, 4);
    assert_eq!(f.data("t.txt").unwrap(), b"0123");
    assert_eq!(b.do_setattr(i, None, Some(0), None, None).unwrap().size, 0);
    assert_eq!(f.data("t.txt").unwrap(), b"");
    // touch -d
    b.do_setattr(i, None, None, Some(1_234_567), None).unwrap();
    assert_eq!(f.mtime("t.txt"), 1_234_567);
    // cp -p: the time set on the open file is given after the upload
    let fh = b.do_open(i, libc::O_WRONLY | libc::O_TRUNC).unwrap();
    b.do_write(fh, 0, b"copied").unwrap();
    b.do_setattr(i, None, None, Some(7_654_321), Some(fh)).unwrap();
    b.do_flush(fh).unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.data("t.txt").unwrap(), b"copied");
    assert_eq!(f.mtime("t.txt"), 7_654_321);
    // ftruncate on an open file
    let fh = b.do_open(i, libc::O_RDWR).unwrap();
    b.do_setattr(i, None, Some(3), None, Some(fh)).unwrap();
    b.do_release(fh).unwrap();
    assert_eq!(f.data("t.txt").unwrap(), b"cop");
}

#[test]
fn renames_replace_as_on_a_local_disk() {
    let f = Fake::default();
    f.file("doc.txt", b"old");
    f.file(".doc.txt.swp", b"new");
    f.dir("d");
    f.dir("empty");
    f.dir("full");
    f.file("full/x", b"x");
    let b = f.bridge();
    let doc = ino(&b, "doc.txt").unwrap();
    // an editor's save: the new file over the old one
    b.do_rename(ROOT, os(".doc.txt.swp"), ROOT, os("doc.txt"), RenameFlags::empty()).unwrap();
    assert_eq!(f.data("doc.txt").unwrap(), b"new");
    assert!(f.data(".doc.txt.swp").is_none());
    assert!(lock(&b.nodes).path(doc).is_none(), "the old file's inode is gone");
    // RENAME_NOREPLACE keeps what is there
    f.file("b.txt", b"b");
    assert_eq!(b.do_rename(ROOT, os("b.txt"), ROOT, os("doc.txt"), RenameFlags::RENAME_NOREPLACE).unwrap_err().raw_os_error(), Some(libc::EEXIST));
    // a folder over an empty one, not over a full one; never a file over a folder
    b.do_rename(ROOT, os("d"), ROOT, os("empty"), RenameFlags::empty()).unwrap();
    assert!(f.data("d").is_none() && f.data("empty").is_some());
    assert_eq!(b.do_rename(ROOT, os("empty"), ROOT, os("full"), RenameFlags::empty()).unwrap_err().raw_os_error(), Some(libc::ENOTEMPTY));
    assert_eq!(b.do_rename(ROOT, os("b.txt"), ROOT, os("full"), RenameFlags::empty()).unwrap_err().raw_os_error(), Some(libc::EISDIR));
    assert_eq!(b.do_rename(ROOT, os("full"), ROOT, os("b.txt"), RenameFlags::empty()).unwrap_err().raw_os_error(), Some(libc::ENOTDIR));
    // into itself
    let full = ino(&b, "full").unwrap();
    assert_eq!(b.do_rename(ROOT, os("full"), full, os("inner"), RenameFlags::empty()).unwrap_err().raw_os_error(), Some(libc::EINVAL));
    // the nodes inside a folder moved along
    let x = ino(&b, "full/x").unwrap();
    b.do_rename(ROOT, os("full"), ROOT, os("moved"), RenameFlags::empty()).unwrap();
    assert_eq!(lock(&b.nodes).path(x), Some(p("moved/x")));
    assert_eq!(b.do_getattr(x).unwrap().size, 1);
}

#[test]
fn deletions_never_take_a_folders_content() {
    let f = Fake::default();
    lock(&f.0).deep = true;
    f.dir("full");
    f.file("full/x", b"x");
    f.dir("empty");
    f.file("y", b"y");
    let b = f.bridge();
    // a phone would delete it all: refused here
    assert_eq!(b.do_rmdir(ROOT, os("full")).unwrap_err().raw_os_error(), Some(libc::ENOTEMPTY));
    assert!(f.data("full/x").is_some());
    b.do_rmdir(ROOT, os("empty")).unwrap();
    assert!(f.data("empty").is_none());
    assert_eq!(b.do_rmdir(ROOT, os("y")).unwrap_err().raw_os_error(), Some(libc::ENOTDIR));
    b.do_unlink(ROOT, os("y")).unwrap();
    assert!(f.data("y").is_none());
    assert_eq!(b.do_lookup(ROOT, os("y")).unwrap_err().raw_os_error(), Some(libc::ENOENT), "the cache knows at once");
    let m = b.do_mkdir(ROOT, os("new"), 0o755).unwrap();
    assert_eq!(m.kind, FileType::Directory);
    assert!(f.data("new").is_some());
    assert_eq!(b.do_mkdir(ROOT, os("new"), 0o755).unwrap_err().raw_os_error(), Some(libc::EEXIST));
}

#[test]
fn a_file_deleted_while_open_is_not_written_back() {
    let f = Fake::default();
    f.file("gone.txt", b"x");
    let b = f.bridge();
    let i = ino(&b, "gone.txt").unwrap();
    let fh = b.do_open(i, libc::O_WRONLY | libc::O_TRUNC).unwrap();
    b.do_write(fh, 0, b"late").unwrap();
    b.do_unlink(ROOT, os("gone.txt")).unwrap();
    b.do_release(fh).unwrap();
    assert!(f.data("gone.txt").is_none());
}

#[test]
fn space_is_the_servers() {
    let f = Fake::default();
    let b = f.bridge();
    assert_eq!(b.do_statfs(ROOT), (1 << 30, 1 << 32));
}

/// The same through the kernel: mounted for real where FUSE can be had (skipped where it
/// cannot: no /dev/fuse, no fusermount3, a container that refuses mounts).
#[test]
fn mounted_through_the_kernel() {
    if !available() {
        eprintln!("FUSE not available: skipped");
        return;
    }
    let f = Fake::default();
    f.dir("docs");
    f.file("docs/readme.txt", b"hello bridge\n");
    let b = f.bridge();
    let alive = b.alive.clone();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = fuser::Config::default();
    cfg.mount_options = vec![MountOption::FSName("ryfile-test".into()), MountOption::Subtype("ryfile".into()), MountOption::DefaultPermissions];
    cfg.n_threads = Some(2);
    let session = match fuser::Session::new(b, dir.path(), &cfg).and_then(|s| s.spawn()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot mount here ({e}): skipped");
            return;
        }
    };
    let m = dir.path();
    let mut names: Vec<String> = std::fs::read_dir(m.join("docs")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, vec!["readme.txt"]);
    assert_eq!(std::fs::read(m.join("docs/readme.txt")).unwrap(), b"hello bridge\n");
    std::fs::write(m.join("docs/new.txt"), b"written through FUSE").unwrap();
    assert_eq!(f.data("docs/new.txt").unwrap(), b"written through FUSE");
    {
        let mut a = std::fs::OpenOptions::new().append(true).open(m.join("docs/new.txt")).unwrap();
        a.write_all(b", appended").unwrap();
    }
    assert_eq!(f.data("docs/new.txt").unwrap(), b"written through FUSE, appended");
    std::fs::rename(m.join("docs/new.txt"), m.join("docs/readme.txt")).unwrap();
    assert_eq!(f.data("docs/readme.txt").unwrap(), b"written through FUSE, appended");
    std::fs::create_dir(m.join("docs/sub")).unwrap();
    assert!(std::fs::remove_dir(m.join("docs")).is_err());
    std::fs::remove_dir(m.join("docs/sub")).unwrap();
    std::fs::remove_file(m.join("docs/readme.txt")).unwrap();
    assert!(f.data("docs/readme.txt").is_none());
    assert_eq!(std::fs::metadata(m.join("docs/readme.txt")).unwrap_err().kind(), io::ErrorKind::NotFound);
    let meta = std::fs::metadata(m.join("docs")).unwrap();
    assert!(meta.is_dir());
    use std::os::unix::fs::MetadataExt;
    assert_eq!(meta.uid(), crate::fsx::my_uid());
    drop(session);
    assert!(!alive.load(Ordering::SeqCst), "the session ended with the unmount");
}

/// A test's bridge takes its temp folder with it.
impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.spool);
    }
}
