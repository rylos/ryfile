//! Local and remote paths behind one face. A remote path is `/:<id>/…` ([`crate::conns`]):
//! its connection is opened on first use and kept, one per server, for browsing, previews
//! and the small operations; a transfer opens its own ([`connect`]) so a long copy never
//! holds up the folder on screen.

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use crate::conns::{self, Conn};
use crate::fsx::{Entry, Kind, Listing};
use crate::i18n::{tr, trf};
use crate::remote::{self, Connect, Fs};

type Slot = Arc<Mutex<Option<Box<dyn Fs>>>>;

#[derive(Default)]
struct Pool {
    conns: RwLock<Vec<Conn>>,
    live: Mutex<HashMap<String, Slot>>,
    /// the MTP devices plugged in now
    mtp: RwLock<Vec<crate::mtp::desktop::Found>>,
}

fn pool() -> &'static Pool {
    static P: OnceLock<Pool> = OnceLock::new();
    P.get_or_init(|| Pool { conns: RwLock::new(conns::load()), live: Mutex::new(HashMap::new()), mtp: RwLock::new(Vec::new()) })
}

pub use crate::conns::is_remote;

/// The saved connections.
pub fn connections() -> Vec<Conn> {
    pool().conns.read().unwrap().clone()
}

pub fn connection(id: &str) -> Option<Conn> {
    if let Some(c) = pool().conns.read().unwrap().iter().find(|c| c.id == id) {
        return Some(c.clone());
    }
    pool().mtp.read().unwrap().iter().find(|f| f.id == id).map(mtp_conn)
}

fn mtp_conn(f: &crate::mtp::desktop::Found) -> Conn {
    Conn { id: f.id.clone(), name: f.label.clone(), kind: conns::Kind::Mtp, ..Default::default() }
}

/// The MTP devices plugged in (read again by [`refresh_devices`]).
pub fn mtp_devices() -> Vec<Conn> {
    pool().mtp.read().unwrap().iter().map(mtp_conn).collect()
}

/// Reads again which MTP devices are plugged in; those gone are let go.
pub fn refresh_devices() {
    let found = crate::mtp::desktop::scan();
    let old = std::mem::replace(&mut *pool().mtp.write().unwrap(), found.clone());
    for o in old {
        if !found.iter().any(|f| f.id == o.id) {
            disconnect(&o.id);
        }
    }
}

/// Changes the saved connections, on the list as it is on the disk now; those that changed
/// are reconnected on next use.
pub fn change_connections(f: impl FnOnce(&mut Vec<Conn>)) -> io::Result<()> {
    let list = conns::change(|all| {
        f(all);
        all.retain(|c| c.kind != conns::Kind::Mtp);
    })?;
    let old = std::mem::replace(&mut *pool().conns.write().unwrap(), list.clone());
    let mut live = pool().live.lock().unwrap();
    for o in old {
        if list.iter().find(|n| n.id == o.id) != Some(&o) {
            live.remove(&o.id);
            crate::bridge::unmount(&o.id);
        }
    }
    Ok(())
}

/// Drops the open connection to a server (Disconnect), and its bridge's mount.
pub fn disconnect(id: &str) {
    pool().live.lock().unwrap().remove(id);
    crate::bridge::unmount(id);
    crate::mtp::desktop::close(id);
}

pub fn is_connected(id: &str) -> bool {
    if id.starts_with("mtp-") {
        return crate::mtp::desktop::is_open(id);
    }
    pool().live.lock().unwrap().get(id).is_some_and(|s| s.try_lock().map(|g| g.is_some()).unwrap_or(true))
}

/// A new connection of its own (a transfer's).
pub fn connect(id: &str) -> io::Result<Box<dyn Fs>> {
    let c = connection(id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr("the connection no longer exists")))?;
    open_conn(&c)
}

/// Runs `f` on the kept connection of `id`, opened when needed; a connection that broke is
/// opened again once.
pub fn with<T>(id: &str, mut f: impl FnMut(&dyn Fs) -> io::Result<T>) -> io::Result<T> {
    let slot = pool().live.lock().unwrap().entry(id.to_string()).or_default().clone();
    let mut g = slot.lock().unwrap();
    for attempt in 0..2 {
        if g.is_none() {
            let c = connection(id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr("the connection no longer exists")))?;
            *g = Some(open_conn(&c)?);
        }
        match f(g.as_deref().unwrap()) {
            Err(e) if attempt == 0 && remote::retryable(&e) => *g = None,
            r => return r,
        }
    }
    unreachable!()
}

/// Opens a connection; an SFTP server seen for the first time has its key remembered.
fn open_conn(c: &Conn) -> io::Result<Box<dyn Fs>> {
    if c.kind == conns::Kind::Mtp {
        let f = pool()
            .mtp
            .read()
            .unwrap()
            .iter()
            .find(|f| f.id == c.id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr("the device was unplugged")))?;
        crate::mtp::desktop::open(&f)?;
    }
    if c.kind == conns::Kind::Sftp {
        let s = remote::sftp::Sftp::connect(c)?;
        if c.host_key.is_empty() && !s.host_key.is_empty() {
            conns::pin_host_key(&c.id, &s.host_key);
            if let Some(x) = pool().conns.write().unwrap().iter_mut().find(|x| x.id == c.id) {
                x.host_key = s.host_key.clone();
            }
        }
        return Ok(Box::new(s));
    }
    c.connect()
}

/// The display name of a remote path's connection.
pub fn conn_name(path: &Path) -> Option<String> {
    let (id, _) = conns::split_path(path)?;
    Some(connection(&id).map(|c| c.name).unwrap_or(id))
}

pub fn split(path: &Path) -> Option<(String, Vec<String>)> {
    conns::split_path(path)
}

fn entry_of(dir: &Path, r: remote::Entry) -> Entry {
    let path = dir.join(&r.name);
    Entry {
        kind: match r.kind {
            'd' => Kind::Dir,
            'l' => Kind::Link,
            _ => Kind::File,
        },
        link_dir: r.link && r.kind == 'd',
        link_target: None,
        broken: false,
        size: r.size,
        mtime: r.mtime,
        atime: 0,
        btime: 0,
        mode: r.mode | if r.kind == 'd' { libc::S_IFDIR } else { libc::S_IFREG },
        uid: 0,
        gid: 0,
        ino: 0,
        dev: 0,
        nlink: 1,
        rel: None,
        trash: None,
        marks: None,
        name: r.name,
        path,
    }
}

/// The entries of a remote folder.
pub fn list(dir: &Path) -> Listing {
    let Some((id, parts)) = split(dir) else {
        return Listing { entries: Vec::new(), error: Some(tr("Invalid remote path").into()) };
    };
    match with(&id, |fs| fs.list(&parts)) {
        Ok(v) => Listing { entries: v.into_iter().filter(|e| remote::plain_name(&e.name)).map(|e| entry_of(dir, e)).collect(), error: None },
        Err(e) => Listing { entries: Vec::new(), error: Some(describe(&e)) },
    }
}

pub fn describe(e: &io::Error) -> String {
    let s = crate::rcore::fsops::describe(e);
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => s,
    }
}

pub fn stat(path: &Path) -> io::Result<Entry> {
    if let Some((id, parts)) = split(path) {
        let parent = path.parent().unwrap_or(Path::new("/"));
        return with(&id, |fs| fs.stat(&parts)).map(|e| {
            let mut e = entry_of(parent, e);
            e.path = path.to_path_buf();
            if parts.is_empty() {
                e.name = conn_name(path).unwrap_or_default();
            }
            e
        });
    }
    Entry::read(path)
}

#[cfg(test)]
pub fn exists(path: &Path) -> bool {
    if is_remote(path) { stat(path).is_ok() } else { path.symlink_metadata().is_ok() }
}

fn bad() -> io::Error {
    io::Error::from_raw_os_error(libc::EINVAL)
}

pub fn mkdir(path: &Path) -> io::Result<()> {
    match split(path) {
        Some((id, parts)) => with(&id, |fs| fs.mkdir(&parts)),
        None => std::fs::create_dir(path),
    }
}

/// An empty new file; fails when the name is taken.
pub fn create_file(path: &Path) -> io::Result<()> {
    write_new(path, &[])
}

/// A new file holding `data`; fails when the name is taken.
pub fn write_new(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    match split(path) {
        Some((id, parts)) => with(&id, |fs| {
            if fs.stat(&parts).is_ok() {
                return Err(io::Error::from_raw_os_error(libc::EEXIST));
            }
            let mut w = fs.writer(&parts, None)?;
            w.write_all(data)?;
            w.finish()
        }),
        None => {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
            // half a file is not left behind
            f.write_all(data).inspect_err(|_| {
                let _ = std::fs::remove_file(path);
            })
        }
    }
}

/// Renames within one place, never over an existing item.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    match (split(from), split(to)) {
        (Some((a, pa)), Some((b, pb))) if a == b => with(&a, |fs| fs.rename(&pa, &pb)),
        (None, None) => crate::fsx::rename_noreplace(from, to),
        _ => Err(io::Error::from_raw_os_error(libc::EXDEV)),
    }
}

/// Deletes a remote item, a folder with everything in it.
pub fn remove_tree(fs: &dyn Fs, parts: &[String]) -> io::Result<()> {
    let e = fs.stat(parts)?;
    if e.is_dir() && !fs.is_link(parts) {
        for c in fs.list(parts)? {
            if !remote::plain_name(&c.name) {
                continue;
            }
            let mut p = parts.to_vec();
            p.push(c.name);
            remove_tree(fs, &p)?;
        }
        fs.remove(parts, true)
    } else {
        fs.remove(parts, e.is_dir())
    }
}

/// The first `max` bytes of a file.
pub fn read_head(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    match split(path) {
        Some((id, parts)) => with(&id, |fs| {
            let r = fs.reader(&parts)?;
            let mut v = Vec::new();
            r.take(max as u64).read_to_end(&mut v)?;
            Ok(v)
        }),
        None => {
            let f = std::fs::File::open(path)?;
            let mut v = Vec::new();
            f.take(max as u64).read_to_end(&mut v)?;
            Ok(v)
        }
    }
}

/// A local copy of a remote file, to open it with an application or show it: in the cache,
/// fetched again when the file changed. `max`: bigger files are refused.
pub fn fetch(path: &Path, max: u64) -> io::Result<PathBuf> {
    let (id, parts) = split(path).ok_or_else(bad)?;
    let e = stat(path)?;
    if e.size > max {
        return Err(io::Error::new(io::ErrorKind::FileTooLarge, trf("{} is too big to open from the server", &[&crate::fsx::human(e.size)])));
    }
    let name = parts.last().cloned().unwrap_or_default();
    let key = {
        use xxhash_rust::xxh3::xxh3_64;
        format!("{:016x}", xxh3_64(path.as_os_str().as_encoded_bytes()))
    };
    let dir = crate::config::cache_dir().join("ryfile/remote").join(key);
    let local = dir.join(&name);
    if let Ok(m) = std::fs::metadata(&local) {
        use std::os::unix::fs::MetadataExt;
        if m.len() == e.size && m.mtime() == e.mtime {
            return Ok(local);
        }
    }
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{name}.part"));
    with(&id, |fs| {
        let mut r = fs.reader(&parts)?;
        let mut out = std::fs::File::create(&tmp)?;
        io::copy(&mut r, &mut out)?;
        out.sync_all()
    })?;
    std::fs::rename(&tmp, &local)?;
    let t = libc::timespec { tv_sec: e.mtime, tv_nsec: 0 };
    if let Ok(c) = std::ffi::CString::new(local.as_os_str().as_encoded_bytes()) {
        // SAFETY: a valid C path and two timespecs
        unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [t, t].as_ptr(), 0) };
    }
    Ok(local)
}

/// A path as the path bar shows it: remote ones as an address (smb://server/share/dir).
pub fn display(path: &Path) -> String {
    match split(path) {
        Some((id, parts)) => match connection(&id) {
            Some(c) => {
                let mut base = crate::conns::Conn { path: String::new(), ..c }.uri();
                base.push_str(&parts.join("/"));
                base
            }
            None => path.display().to_string(),
        },
        None => path.display().to_string(),
    }
}

/// What the path bar was given, when it is a server address: the folder of a saved
/// connection to that server, or a new connection to save (Err).
pub fn resolve_address(text: &str) -> Option<Result<PathBuf, Conn>> {
    if !text.contains("://") && !text.starts_with("\\\\") {
        return None;
    }
    let want = crate::conns::parse_address(text)?;
    let all = connections();
    let same = |c: &&Conn| {
        c.kind == want.kind
            && c.host.eq_ignore_ascii_case(&want.host)
            && (want.port == 0 || c.port == want.port)
            && (want.user.is_empty() || c.user == want.user)
    };
    let Some(c) = all.iter().find(same) else { return Some(Err(want)) };
    let parts: Vec<String> = want.path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
    Some(Ok(crate::conns::join(&c.id, &parts)))
}

/// Where a connection opens: its folder, or for SFTP without one the user's home on the
/// server (asked once, then kept with the connection). Blocking: call it on a thread.
pub fn start_of(id: &str) -> io::Result<PathBuf> {
    let c = connection(id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr("the connection no longer exists")))?;
    if c.kind != crate::conns::Kind::Sftp || !c.path.is_empty() {
        // the connection is opened here, so a refused login shows at once
        with(id, |_| Ok(()))?;
        return Ok(c.start());
    }
    let home = with(id, |fs| Ok(fs.home()))?;
    if !home.is_empty() {
        let put = |all: &mut Vec<Conn>| {
            if let Some(x) = all.iter_mut().find(|x| x.id == id) {
                x.path = home.join("/");
            }
        };
        let _ = conns::change(put);
        put(&mut pool().conns.write().unwrap());
    }
    Ok(crate::conns::join(id, &home))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_never_takes_a_used_name() {
        let dir = std::env::temp_dir().join(format!("ryfile-vfs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("Pasted image.png");
        write_new(&p, b"\x89PNG one").unwrap();
        assert_eq!(write_new(&p, b"two").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&p).unwrap(), b"\x89PNG one");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
