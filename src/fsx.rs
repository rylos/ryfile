//! Filesystem basics: the entries of a folder, read on a background thread, and the
//! formats the list shows them in (sizes, dates and modes the way eza prints them).

use crate::i18n::tr;
use std::cmp::Ordering;
use std::ffi::CString;
use std::fs::{self, Metadata};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dir,
    File,
    Link,
    Other,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    /// a link that points at a folder: opens like one
    pub link_dir: bool,
    pub link_target: Option<String>,
    pub broken: bool,
    pub size: u64,
    pub mtime: i64,
    /// last access and birth (statx), 0 when not known
    pub atime: i64,
    pub btime: i64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    #[allow(dead_code)]
    pub ino: u64,
    #[allow(dead_code)]
    pub dev: u64,
    #[allow(dead_code)]
    pub nlink: u64,
    /// in a flat or search listing: the folder it is in, relative to the root
    pub rel: Option<String>,
    /// a trash listing: where it came from and when it was deleted
    pub trash: Option<TrashInfo>,
    /// its colour labels, tags, rating and comment (marks.rs), read with the listing
    pub marks: Option<Box<crate::marks::Marks>>,
}

#[derive(Clone, Debug)]
pub struct TrashInfo {
    pub original: PathBuf,
    pub deleted: String,
    pub info_file: PathBuf,
}

impl Entry {
    pub fn from_meta(path: PathBuf, name: String, meta: &Metadata) -> Self {
        let ft = meta.file_type();
        let mut e = Entry {
            name,
            kind: if ft.is_dir() {
                Kind::Dir
            } else if ft.is_file() {
                Kind::File
            } else if ft.is_symlink() {
                Kind::Link
            } else {
                Kind::Other
            },
            link_dir: false,
            link_target: None,
            broken: false,
            size: meta.len(),
            mtime: meta.mtime(),
            atime: meta.atime(),
            btime: meta.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64),
            mode: meta.permissions().mode(),
            uid: meta.uid(),
            gid: meta.gid(),
            ino: meta.ino(),
            dev: meta.dev(),
            nlink: meta.nlink(),
            rel: None,
            trash: None,
            marks: None,
            path,
        };
        if e.kind == Kind::Link {
            e.link_target = fs::read_link(&e.path).ok().map(|t| t.to_string_lossy().into_owned());
            match fs::metadata(&e.path) {
                Ok(m) => {
                    e.link_dir = m.is_dir();
                    if m.is_file() {
                        e.size = m.len();
                    }
                }
                Err(_) => e.broken = true,
            }
        }
        e
    }

    pub fn read(path: &Path) -> std::io::Result<Entry> {
        let meta = fs::symlink_metadata(path)?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
        Ok(Entry::from_meta(path.to_path_buf(), name, &meta))
    }

    pub fn is_dir_like(&self) -> bool {
        self.kind == Kind::Dir || self.link_dir
    }

    pub fn hidden(&self) -> bool {
        self.name.starts_with('.')
    }

    pub fn ext(&self) -> String {
        ext(&self.name)
    }
}

pub fn ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub struct Listing {
    pub entries: Vec<Entry>,
    pub error: Option<String>,
}

/// The entries of one folder; links are followed for their kind, never for the walk.
pub fn list(dir: &Path) -> Listing {
    // an archive, or a folder inside one, here or on a server
    if let Some(l) = crate::arcfs::list(dir) {
        return l;
    }
    if crate::vfs::is_remote(dir) {
        return crate::vfs::list(dir);
    }
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => return Listing { entries: Vec::new(), error: Some(describe(&e)) },
    };
    let mut entries = Vec::with_capacity(256);
    // the labels and tags, on the local file systems that keep them (one call more a file)
    let mut marks = crate::marks::kept_here(dir);
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        let path = item.path();
        match item.metadata() {
            Ok(meta) => {
                let mut e = Entry::from_meta(path, name, &meta);
                if marks {
                    match crate::marks::read(&e.path) {
                        Ok(m) => e.marks = m.map(Box::new),
                        Err(err) if crate::marks::unsupported(&err) => marks = false,
                        Err(_) => {}
                    }
                }
                entries.push(e);
            }
            Err(_) => continue,
        }
    }
    Listing { entries, error: None }
}

pub fn describe(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::EACCES) | Some(libc::EPERM) => tr("Permission denied").into(),
        Some(libc::ENOENT) => tr("No such file or folder").into(),
        Some(libc::ENOSPC) => tr("No space left on the device").into(),
        Some(libc::EROFS) => tr("Read-only file system").into(),
        Some(libc::EXDEV) => tr("Not on the same file system").into(),
        Some(libc::ENOTEMPTY) => tr("Folder not empty").into(),
        Some(libc::EEXIST) => tr("Already exists").into(),
        Some(libc::ENAMETOOLONG) => tr("Name too long").into(),
        Some(libc::EIO) => tr("Input/output error").into(),
        _ => {
            let s = e.to_string();
            s.split(" (os error").next().unwrap_or(&s).to_string()
        }
    }
}

// ---- sorting ----

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum SortKey {
    Name,
    Size,
    Modified,
    Kind,
    Created,
    Accessed,
    /// by pixels, from the media cache (mediacols.rs)
    Dimensions,
    Duration,
}

/// Natural order: "file2" before "file10", case folded.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    bi.next();
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = fold(x).cmp(&fold(y));
                if o != Ordering::Equal {
                    return o;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn fold(c: char) -> char {
    let c = match c {
        'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' | 'À' | 'Á' | 'Â' | 'Ä' => 'a',
        'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' => 'i',
        'ò' | 'ó' | 'ô' | 'ö' | 'õ' | 'Ò' | 'Ó' | 'Ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Ü' => 'u',
        'ç' | 'Ç' => 'c',
        'ñ' | 'Ñ' => 'n',
        c => c,
    };
    c.to_lowercase().next().unwrap_or(c)
}

/// Natural order of two names already folded (lowercase, no accents), without allocating.
fn natural_folded(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let si = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let na = a[si..i].trim_start_matches('0');
            let nb = b[sj..j].trim_start_matches('0');
            let o = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if o != Ordering::Equal {
                return o;
            }
            continue;
        }
        // byte order of UTF-8 is code point order
        let o = ab[i].cmp(&bb[j]);
        if o != Ordering::Equal {
            return o;
        }
        i += 1;
        j += 1;
    }
    (ab.len() - i).cmp(&(bb.len() - j))
}

pub fn sort(entries: &mut Vec<Entry>, key: SortKey, ascending: bool, folders_first: bool) {
    // the keys once per entry, not once per comparison: 100k names sort in a few ms
    let num = |e: &Entry| -> u64 {
        match key {
            SortKey::Created => e.btime.max(0) as u64,
            SortKey::Accessed => e.atime.max(0) as u64,
            SortKey::Dimensions => crate::mediacols::cached(&e.path, e.mtime).and_then(|m| m.dims).map_or(0, |(w, h)| w as u64 * h as u64),
            SortKey::Duration => crate::mediacols::cached(&e.path, e.mtime).and_then(|m| m.secs).map_or(0, |s| (s * 1000.0) as u64),
            _ => 0,
        }
    };
    let keys: Vec<(bool, String, String, u64)> = entries
        .iter()
        .map(|e| (e.is_dir_like(), e.name.chars().map(fold).collect(), if key == SortKey::Kind { e.ext() } else { String::new() }, num(e)))
        .collect();
    let mut idx: Vec<usize> = (0..entries.len()).collect();
    idx.sort_by(|&x, &y| {
        let (a, b) = (&entries[x], &entries[y]);
        let (ka, kb) = (&keys[x], &keys[y]);
        if folders_first {
            let o = kb.0.cmp(&ka.0);
            if o != Ordering::Equal {
                return o;
            }
        }
        let name = || natural_folded(&ka.1, &kb.1).then_with(|| a.name.cmp(&b.name));
        let o = match key {
            SortKey::Name => name(),
            SortKey::Size => a.size.cmp(&b.size).then_with(name),
            SortKey::Modified => a.mtime.cmp(&b.mtime).then_with(name),
            SortKey::Kind => ka.2.cmp(&kb.2).then_with(name),
            SortKey::Created | SortKey::Accessed | SortKey::Dimensions | SortKey::Duration => ka.3.cmp(&kb.3).then_with(name),
        };
        if ascending { o } else { o.reverse() }
    });
    let mut old: Vec<Option<Entry>> = std::mem::take(entries).into_iter().map(Some).collect();
    *entries = idx.into_iter().map(|i| old[i].take().expect("each index once")).collect();
}

// ---- formats ----

/// Size as eza prints it: 1.2k, 34M, decimal by default, binary on request.
pub fn size_parts(bytes: u64, binary: bool) -> (String, char) {
    let base = if binary { 1024.0 } else { 1000.0 };
    let units = ['k', 'M', 'G', 'T', 'P'];
    if (bytes as f64) < base {
        return (bytes.to_string(), 'b');
    }
    let mut v = bytes as f64;
    let mut u = 0;
    v /= base;
    while v >= base && u < units.len() - 1 {
        v /= base;
        u += 1;
    }
    let num = if v < 10.0 { format!("{v:.1}") } else { format!("{:.0}", v) };
    let unit = units[u];
    (format!("{num}{}{}", unit, if binary { "i" } else { "" }), unit)
}

pub fn human(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = bytes as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v < 10.0 {
        format!("{v:.2} {}", units[u])
    } else if v < 100.0 {
        format!("{v:.1} {}", units[u])
    } else {
        format!("{v:.0} {}", units[u])
    }
}

pub fn human_count(n: u64) -> String {
    group_digits(n, if crate::i18n::current() == crate::i18n::Lang::It { '.' } else { ',' })
}

/// `n` with its thousands apart: 651730 → "651,730" in English, "651.730" in Italian.
fn group_digits(n: u64, sep: char) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
}

pub fn local_time(t: i64) -> LocalTime {
    // SAFETY: localtime_r with valid pointers
    let tm = unsafe {
        let tt = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&tt, &mut tm);
        tm
    };
    LocalTime {
        year: tm.tm_year.saturating_add(1900),
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        min: tm.tm_min as u32,
        sec: tm.tm_sec as u32,
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// translated where they are shown
pub(crate) const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The date column the way eza prints it: time for the last half year, year before.
pub fn eza_date(t: i64, full: bool) -> String {
    if t == 0 {
        return "-".into();
    }
    let lt = local_time(t);
    let m = tr(MONTHS[(lt.month as usize).clamp(1, 12) - 1]);
    if full {
        return format!("{:>2} {} {} {:02}:{:02}", lt.day, m, lt.year, lt.hour, lt.min);
    }
    if now().abs_diff(t) < 180 * 86400 { format!("{:>2} {} {:02}:{:02}", lt.day, m, lt.hour, lt.min) } else { format!("{:>2} {} {:>5}", lt.day, m, lt.year) }
}

pub fn iso_date(t: i64) -> String {
    let lt = local_time(t);
    format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", lt.year, lt.month, lt.day, lt.hour, lt.min, lt.sec)
}

/// The mode column the way `ls -l` and eza print it.
pub fn mode_string(kind: Kind, mode: u32) -> String {
    let t = match kind {
        Kind::Dir => 'd',
        Kind::Link => 'l',
        Kind::Other => 's',
        Kind::File => '.',
    };
    let bits = [(0o400, 'r'), (0o200, 'w'), (0o100, 'x'), (0o040, 'r'), (0o020, 'w'), (0o010, 'x'), (0o004, 'r'), (0o002, 'w'), (0o001, 'x')];
    let mut out = String::with_capacity(10);
    out.push(t);
    for (i, (bit, ch)) in bits.iter().enumerate() {
        let mut c = if mode & bit != 0 { *ch } else { '-' };
        if *ch == 'x' {
            let special = match i {
                2 => 0o4000,
                5 => 0o2000,
                _ => 0o1000,
            };
            if mode & special != 0 {
                c = if mode & bit != 0 {
                    if i == 8 { 't' } else { 's' }
                } else if i == 8 {
                    'T'
                } else {
                    'S'
                };
            }
        }
        out.push(c);
    }
    out
}

// ---- users and groups ----

pub fn user_name(uid: u32) -> String {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<std::collections::HashMap<u32, String>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(n) = cache.lock().unwrap().get(&uid) {
        return n.clone();
    }
    let name = lookup_passwd(uid).unwrap_or_else(|| uid.to_string());
    cache.lock().unwrap().insert(uid, name.clone());
    name
}

pub fn group_name(gid: u32) -> String {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<std::collections::HashMap<u32, String>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(n) = cache.lock().unwrap().get(&gid) {
        return n.clone();
    }
    let name = lookup_group(gid).unwrap_or_else(|| gid.to_string());
    cache.lock().unwrap().insert(gid, name.clone());
    name
}

fn lookup_passwd(uid: u32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    // SAFETY: getpwuid_r with a buffer we own
    unsafe {
        let mut pw: libc::passwd = std::mem::zeroed();
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        if libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr() as *mut _, buf.len(), &mut out) == 0 && !out.is_null() {
            return Some(std::ffi::CStr::from_ptr(pw.pw_name).to_string_lossy().into_owned());
        }
    }
    None
}

fn lookup_group(gid: u32) -> Option<String> {
    let mut buf = vec![0u8; 8192];
    // SAFETY: getgrgid_r with a buffer we own
    unsafe {
        let mut gr: libc::group = std::mem::zeroed();
        let mut out: *mut libc::group = std::ptr::null_mut();
        if libc::getgrgid_r(gid, &mut gr, buf.as_mut_ptr() as *mut _, buf.len(), &mut out) == 0 && !out.is_null() {
            return Some(std::ffi::CStr::from_ptr(gr.gr_name).to_string_lossy().into_owned());
        }
    }
    None
}

pub fn my_uid() -> u32 {
    // SAFETY: no arguments
    unsafe { libc::getuid() }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Free and total bytes of the file system holding `path`.
pub fn space(path: &Path) -> Option<(u64, u64)> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs with a valid C string
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut s) != 0 {
            return None;
        }
        Some((s.f_bavail as u64 * s.f_frsize as u64, s.f_blocks as u64 * s.f_frsize as u64))
    }
}

/// Whether we may write in `path` (access W_OK).
pub fn writable(path: &Path) -> bool {
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: access with a valid C string
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

/// rename(2) that never replaces: renameat2 RENAME_NOREPLACE, EEXIST if the target exists.
pub fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    let a = CString::new(from.as_os_str().as_bytes())?;
    let b = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: valid C strings
    let rc = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    // file systems without RENAME_NOREPLACE (some FUSE, old NFS): check, then rename
    if err.raw_os_error() == Some(libc::EINVAL) || err.raw_os_error() == Some(libc::ENOSYS) {
        if fs::symlink_metadata(to).is_ok() {
            return Err(std::io::Error::from_raw_os_error(libc::EEXIST));
        }
        return fs::rename(from, to);
    }
    Err(err)
}

/// The name a file is written under until it is complete, as Dolphin's: `<name>.part`,
/// visible beside it. A copy cut short by a crash leaves it in sight, and the next copy of
/// the same file writes over it. A name too long for the suffix is cut at a character.
pub fn part_leaf(name: &str) -> String {
    let mut end = name.len().min(250);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}.part", &name[..end])
}

/// A name that does not exist yet in `dir`: "name (2).ext", "name (3).ext"…
pub fn unique_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = split_ext(name);
    for n in 2.. {
        let cand = dir.join(format!("{stem} ({n}){ext}"));
        if fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    unreachable!()
}

/// "archive.tar.gz" → ("archive", ".tar.gz"); "photo.jpg" → ("photo", ".jpg"); ".bashrc" → (".bashrc", "")
pub fn split_ext(name: &str) -> (&str, &str) {
    let lower = name.to_ascii_lowercase();
    for double in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz4", ".tar.lzma"] {
        if lower.ends_with(double) && name.len() > double.len() {
            let i = name.len() - double.len();
            return (&name[..i], &name[i..]);
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// Whether a name is taken in the folder (case-insensitive file systems included).
pub fn rename_target_taken(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

pub fn same_fs(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev(),
        _ => false,
    }
}

/// The paths that are not inside another of them, each once, in the order given. A folder
/// takes what is in it along, so anything also chosen inside it (search results list both a
/// folder and the files in it) would be copied or archived twice, be gone by its turn once
/// the folder had moved, or be trashed and deleted twice. Each path looks for the folders
/// above it among the chosen, a set lookup per level, rather than at every other path: a
/// Select All of thousands stays quick. A link on the way up is copied as a link, not gone
/// into, so what was chosen beyond it stays chosen, and goes first: once the link had moved
/// or gone to the trash, it would be out of reach. Only the few with a chosen folder above
/// them are looked at on disk, and only locally: a server's links (`/:<id>/…`) are not seen,
/// as nothing here may wait on the network, and count as folders.
pub fn outermost(paths: &[PathBuf]) -> Vec<PathBuf> {
    use std::collections::HashSet;
    let chosen: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let mut seen: HashSet<&Path> = HashSet::with_capacity(paths.len());
    let (mut beyond_links, mut outer) = (Vec::new(), Vec::new());
    for p in paths {
        if !seen.insert(p.as_path()) {
            continue;
        }
        let Some(above) = p.ancestors().skip(1).find(|a| chosen.contains(a)) else {
            outer.push(p.clone());
            continue;
        };
        // every step from the parent up to that folder, the folder itself included
        let beyond_link = p
            .ancestors()
            .skip(1)
            .take_while(|a| *a != above)
            .chain(std::iter::once(above))
            .any(|a| !crate::vfs::is_remote(a) && fs::symlink_metadata(a).is_ok_and(|m| m.file_type().is_symlink()));
        if beyond_link {
            beyond_links.push(p.clone());
        }
    }
    beyond_links.extend(outer);
    beyond_links
}

/// `~` for the home folder in what the user reads.
pub fn tilde(path: &Path) -> String {
    let home = home();
    if let Ok(rest) = path.strip_prefix(&home) {
        if rest.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

pub fn expand_tilde(text: &str) -> PathBuf {
    let t = text.trim();
    if t == "~" {
        return home();
    }
    if let Some(rest) = t.strip_prefix("~/") {
        return home().join(rest);
    }
    if let Some(rest) = t.strip_prefix("file://") {
        return percent_decode_path(rest);
    }
    PathBuf::from(t)
}

/// The bytes of a percent-encoded path: names need not be UTF-8.
pub fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            let hex = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hex(b[i + 1]) * 16 + hex(b[i + 2]));
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
pub fn percent_decode(s: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(s)).into_owned()
}

pub fn percent_decode_path(s: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(percent_decode_bytes(s)))
}

pub fn file_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for &c in path.as_os_str().as_bytes() {
        if c.is_ascii_alphanumeric() || b"/-_.~!$&'()*+,;=:@".contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

/// Glob with `*` and `?`, case-insensitive.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// What a search query matches: a glob when it has wildcards, a substring otherwise.
pub fn query_matches(query: &str, name: &str) -> bool {
    if query.contains('*') || query.contains('?') { glob_match(query, name) } else { name.to_lowercase().contains(&query.to_lowercase()) }
}

/// Fuzzy match: every character of the query in order; a score that prefers runs,
/// word starts and the start of the name. None when it does not match.
pub fn fuzzy_score(query: &str, name: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    // characters compared one by one, each folded on its own: lowercasing the whole name
    // can change its length ("İ" becomes two characters)
    let q: Vec<char> = query.chars().map(fold).collect();
    let n: Vec<char> = name.chars().collect();
    let mut score = 0;
    let mut qi = 0;
    let mut prev_match = false;
    for (i, &c) in n.iter().enumerate() {
        if qi < q.len() && fold(c) == q[qi] {
            score += 1;
            if prev_match {
                score += 5;
            }
            if i == 0 {
                score += 8;
            } else {
                let p = n[i - 1];
                if !p.is_alphanumeric() || (p.is_lowercase() && c.is_uppercase()) {
                    score += 4;
                }
            }
            qi += 1;
            prev_match = true;
        } else {
            prev_match = false;
        }
    }
    if qi < q.len() {
        return None;
    }
    let folded: String = n.iter().map(|&c| fold(c)).collect();
    let qs: String = q.iter().collect();
    if folded.contains(&qs) {
        score += 10;
    }
    Some(score * 100 - n.len() as i32)
}

#[cfg(test)]
mod tests {
    #[test]
    fn thousands_follow_the_language() {
        assert_eq!(super::group_digits(651_730, ','), "651,730");
        assert_eq!(super::group_digits(1_234_567, '.'), "1.234.567");
        assert_eq!(super::group_digits(999, ','), "999");
    }

    use super::*;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    /// What lies inside another chosen folder goes; siblings, and a name that only starts
    /// like a chosen folder's, stay; one chosen twice is there once; the order is kept.
    #[test]
    fn outermost_keeps_the_outer_paths() {
        let got = outermost(&paths(&["/n/a/x.txt", "/n/a", "/n/b", "/n/a/sub/deep", "/n/bc", "/n/b/", "/n/a/b/c"]));
        assert_eq!(got, paths(&["/n/a", "/n/b", "/n/bc"]));
        assert_eq!(outermost(&paths(&["/n/z", "/n/y", "/n/z"])), paths(&["/n/z", "/n/y"]));
        assert_eq!(outermost(&paths(&["/n/a/b", "/n/a/bc"])), paths(&["/n/a/b", "/n/a/bc"]));
        assert!(outermost(&[]).is_empty());
    }

    /// A server's paths are paths like the others.
    #[test]
    fn outermost_on_a_server() {
        let got = outermost(&paths(&["/:srv/home/m/f", "/:srv/home/m", "/:other/home/m/f"]));
        assert_eq!(got, paths(&["/:srv/home/m", "/:other/home/m/f"]));
    }

    /// What was chosen beyond a link stays chosen, ahead of the rest: the link is copied as a
    /// link, not gone into.
    #[test]
    fn outermost_stops_at_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (top, real) = (dir.path().join("top"), dir.path().join("real"));
        fs::create_dir_all(top.join("plain")).unwrap();
        fs::create_dir_all(real.join("in")).unwrap();
        std::os::unix::fs::symlink(&real, top.join("link")).unwrap();
        let chosen = vec![top.clone(), top.join("plain/f"), top.join("link/in/f"), top.join("link")];
        assert_eq!(outermost(&chosen), vec![top.join("link/in/f"), top.clone()]);
        // the link chosen with what is beyond it: both stay
        let chosen = vec![top.join("link"), top.join("link/in")];
        assert_eq!(outermost(&chosen), vec![top.join("link/in"), top.join("link")]);
    }

    /// A Select All of many thousands stays quick: no comparison of every pair.
    #[test]
    fn outermost_of_many() {
        let mut many: Vec<PathBuf> = (0..50_000).map(|i| PathBuf::from(format!("/n/many/f{i}"))).collect();
        many.push(PathBuf::from("/n/many"));
        let t = std::time::Instant::now();
        assert_eq!(outermost(&many), paths(&["/n/many"]));
        assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
    }

    #[test]
    fn natural() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("File", "file"), Ordering::Less);
        assert_eq!(natural_cmp("àbc", "abd"), Ordering::Less);
        let mk = |n: &str| {
            Entry::read(Path::new("/")).map(|mut e| {
                e.name = n.into();
                e.kind = Kind::File;
                e
            })
        };
        let mut v: Vec<Entry> = ["file10", "File2", "file1", "àlpha", "beta"].iter().map(|n| mk(n).unwrap()).collect();
        sort(&mut v, SortKey::Name, true, true);
        let names: Vec<&str> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["àlpha", "beta", "file1", "File2", "file10"]);
    }

    #[test]
    fn globs() {
        assert!(glob_match("*.mkv", "Film.MKV"));
        assert!(glob_match("a?c*", "abcdef"));
        assert!(!glob_match("*.mkv", "film.mp4"));
    }

    #[test]
    fn modes() {
        assert_eq!(mode_string(Kind::File, 0o4755), ".rwsr-xr-x");
        assert_eq!(mode_string(Kind::Dir, 0o1777), "drwxrwxrwt");
    }

    #[test]
    fn ext_split() {
        assert_eq!(split_ext("a.tar.gz"), ("a", ".tar.gz"));
        assert_eq!(split_ext(".bashrc"), (".bashrc", ""));
        assert_eq!(split_ext("x.JPG"), ("x", ".JPG"));
    }

    #[test]
    fn uri() {
        assert_eq!(file_uri(Path::new("/a b/è")), "file:///a%20b/%C3%A8");
        assert_eq!(percent_decode("/a%20b/%C3%A8"), "/a b/è");
    }

    #[test]
    fn fuzzy() {
        assert!(fuzzy_score("dwn", "Downloads").is_some());
        assert!(fuzzy_score("xyz", "Downloads").is_none());
        assert!(fuzzy_score("doc", "Documents").unwrap() > fuzzy_score("doc", "my_old_code").unwrap_or(i32::MIN));
        assert!(fuzzy_score("a", "İa").is_some());
        assert!(fuzzy_score("è", "Perché").is_some());
    }
}

#[cfg(test)]
mod bench {
    /// `RYFILE_BENCH_DIR=/path cargo test --release bench_list -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_list() {
        let dir = std::env::var("RYFILE_BENCH_DIR").expect("RYFILE_BENCH_DIR");
        let mut best = f64::MAX;
        let mut n = 0;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let mut l = super::list(std::path::Path::new(&dir));
            super::sort(&mut l.entries, super::SortKey::Name, true, true);
            best = best.min(t.elapsed().as_secs_f64());
            n = l.entries.len();
        }
        println!("{n} entries: list + natural sort in {:.1} ms", best * 1000.0);
    }
}
