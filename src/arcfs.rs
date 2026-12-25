//! Archives opened like folders, as rynas's File does (`rynas-files/src/archive.rs`): zip,
//! 7z, jar, iso and cab are listed with 7-Zip, rar with unrar, tar (plain or compressed)
//! with GNU tar and the decompressor it runs by name (optional packages: a missing one is
//! said by name, not taken for a damaged archive). A path goes on below the archive file
//! (`/home/x/a.zip/dir/file.txt`, [`locate`]); single members are streamed out of it
//! ([`cat`]) and copied out by extraction (the `ExtractMembers` job). Read-only: nothing is
//! ever written into an archive. An archive on a server is fetched to the cache first
//! ([`crate::vfs::fetch`]) and read there.
//!
//! A password-protected archive asks for its password ([`take_ask`]: the interface shows the
//! question) when it is browsed or a member is taken out; the password is kept in memory for
//! the session ([`set_password`]), never on disk, and goes to the tools on their standard
//! input ([`spawn`]), never on the command line.

use crate::fsx::{Entry, Kind, Listing};
use crate::i18n::{tr, trf};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// anything 7z reads directly: zip, 7z, jar, iso, cab
    SevenZip,
    Rar,
    /// tar, with the flag GNU tar needs for its compression
    Tar(Option<&'static str>),
}

/// The tar archives by their extension, with GNU tar's flag for the compression.
const TAR: [(&str, Option<&str>); 12] = [
    (".tar", None),
    (".tar.gz", Some("-z")),
    (".tgz", Some("-z")),
    (".tar.bz2", Some("-j")),
    (".tbz2", Some("-j")),
    (".tbz", Some("-j")),
    (".tar.xz", Some("-J")),
    (".txz", Some("-J")),
    (".tar.zst", Some("--zstd")),
    (".tar.zstd", Some("--zstd")),
    (".tzst", Some("--zstd")),
    (".tzstd", Some("--zstd")),
];

/// The format of an archive that can be opened as a folder, from its name.
pub fn format(name: &str) -> Option<Format> {
    let n = name.to_ascii_lowercase();
    if let Some((_, flag)) = TAR.iter().find(|(ext, _)| n.ends_with(ext)) {
        return Some(Format::Tar(*flag));
    }
    if n.ends_with(".rar") {
        return Some(Format::Rar);
    }
    [".zip", ".7z", ".jar", ".iso", ".cab"].iter().any(|e| n.ends_with(e)).then_some(Format::SevenZip)
}

/// Whether an entry is an archive that opens as a folder (rynas's `isBrowsable`): a file of
/// one of [`format`]'s kinds that is not itself inside an archive.
pub fn browsable(e: &Entry) -> bool {
    e.kind == Kind::File && format(&e.name).is_some() && !inside(&e.path)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    /// normalised: no leading "./" or "/", no trailing "/"
    pub path: String,
    /// the name exactly as stored, for the tools
    pub raw: String,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
    /// its data wants the archive's password
    pub encrypted: bool,
}

// ---- passwords ----

/// A password typed for an archive (as shown: local or on a server), for the session only:
/// it holds while the archive keeps the size and mtime it had when the password was first
/// used.
struct Secret {
    pw: String,
    stamp: Option<(u64, i64)>,
}

fn passwords() -> &'static Mutex<HashMap<PathBuf, Secret>> {
    static P: OnceLock<Mutex<HashMap<PathBuf, Secret>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// Keeps the password typed for `archive`, in memory, for the session.
pub fn set_password(archive: &Path, pw: &str) {
    passwords().lock().unwrap().insert(archive.to_path_buf(), Secret { pw: pw.to_string(), stamp: None });
    locks().lock().unwrap().remove(archive);
}

pub fn has_password(archive: &Path) -> bool {
    passwords().lock().unwrap().contains_key(archive)
}

/// Drops the password of `archive` (it was wrong): the next attempt asks again.
pub fn forget_password(archive: &Path) {
    passwords().lock().unwrap().remove(archive);
}

/// The password kept for `archive`, whose local copy is `local`, while the archive is
/// unchanged; an archive changed since loses it.
pub fn password_for(archive: &Path, local: &Path) -> Option<String> {
    let meta = fs::metadata(local).ok()?;
    let now = (meta.len(), meta.mtime());
    let mut all = passwords().lock().unwrap();
    let s = all.get_mut(archive)?;
    match s.stamp {
        None => s.stamp = Some(now),
        Some(was) if was != now => {
            all.remove(archive);
            return None;
        }
        Some(_) => {}
    }
    Some(s.pw.clone())
}

/// Why an archive could not be read: it wants a password, or the one given was wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
    Needed,
    Wrong,
}

fn locks() -> &'static Mutex<HashMap<PathBuf, Lock>> {
    static L: OnceLock<Mutex<HashMap<PathBuf, Lock>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Whether the last reading of `archive` stopped for its password.
pub fn lock_of(archive: &Path) -> Option<Lock> {
    locks().lock().unwrap().get(archive).copied()
}

/// The archives seen holding encrypted data: copying out of one asks its password first.
fn encrypted() -> &'static Mutex<HashSet<PathBuf>> {
    static E: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    E.get_or_init(Default::default)
}

/// Whether taking items out of `archive` wants a password that is not known yet. No file
/// system access: from what its listing said.
pub fn wants_password(archive: &Path) -> bool {
    encrypted().lock().unwrap().contains(archive) && !has_password(archive)
}

/// The message of an archive that stopped for its password.
pub fn lock_text(lock: Lock) -> &'static str {
    match lock {
        Lock::Needed => tr("The archive is protected by a password"),
        Lock::Wrong => tr("Wrong password"),
    }
}

/// A question for the interface: the password of `archive` (`wrong`: the one given was not it).
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub archive: PathBuf,
    pub wrong: bool,
}

fn asks() -> &'static Mutex<Vec<Ask>> {
    static A: OnceLock<Mutex<Vec<Ask>>> = OnceLock::new();
    A.get_or_init(Default::default)
}

/// Records the stop of `archive` for its password and asks for it (browsing it, taking a
/// member out to open or show it).
fn ask(archive: &Path, lock: Lock) {
    let a = Ask { archive: archive.to_path_buf(), wrong: lock == Lock::Wrong };
    let mut q = asks().lock().unwrap();
    q.retain(|x| x.archive != a.archive);
    q.push(a);
}

/// The next password asked for, for the interface to show the question.
pub fn take_ask() -> Option<Ask> {
    let mut q = asks().lock().unwrap();
    (!q.is_empty()).then(|| q.remove(0))
}

/// The error of a member that could not come out for want of the archive's password.
fn locked_error(lock: Lock) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, lock_text(lock))
}

/// Whether a tool's message says the archive wants a (better) password.
pub fn says_password(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    ["passw", "passphrase", "encrypt", "read error in the file stdin"].iter().any(|w| low.contains(w))
}

/// Starts `cmd` in a session of its own, with no terminal for the tools to ask on (unrar
/// and bsdtar would read a password from it, and wait), and the password, when there is
/// one, as a line on its standard input: never on the command line, where `ps` shows it.
pub fn spawn(cmd: &mut Command, pw: Option<&str>) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe; a fresh child is never a group leader
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            // gone with the thread that waits for it, never left behind
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    if pw.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn()?;
    if let (Some(pw), Some(mut stdin)) = (pw, child.stdin.take()) {
        // a line fits in the pipe: written at once, closed when dropped
        let _ = stdin.write_all(format!("{pw}\n").as_bytes());
    }
    Ok(child)
}

/// Reads a child's standard error on a thread (up to 64 KiB): a full pipe would stop it.
fn read_errors(child: &mut Child) -> std::thread::JoinHandle<String> {
    let stderr = child.stderr.take();
    std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = stderr {
            let _ = io::Read::read_to_string(&mut io::Read::take(e, 64 * 1024), &mut s);
        }
        s
    })
}

// ---- where archives are ----

/// The archives opened so far (rynas's `rememberArchive`): what is under them is inside.
fn roots() -> &'static RwLock<HashSet<PathBuf>> {
    static R: OnceLock<RwLock<HashSet<PathBuf>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

pub fn remember(archive: &Path) {
    if !roots().read().unwrap().contains(archive) {
        roots().write().unwrap().insert(archive.to_path_buf());
    }
}

/// The archive opened so far that `path` is (inner "") or is inside, with the path within
/// it; None elsewhere. No file system access: for the interface's checks.
pub fn archive_of(path: &Path) -> Option<(PathBuf, String)> {
    let roots = roots().read().unwrap();
    let root = roots.iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len())?;
    let inner = path.strip_prefix(root).ok()?.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
    Some((root.clone(), inner))
}

/// Whether `path` is an item inside an archive (the archive file itself is not).
pub fn inside(path: &Path) -> bool {
    archive_of(path).is_some_and(|(_, inner)| !inner.is_empty())
}

/// Whether a folder shown is an archive or a folder inside one: read-only.
pub fn in_archive(dir: &Path) -> bool {
    archive_of(dir).is_some()
}

/// Whether a file is opened from a local copy: on a server or inside an archive.
pub fn fetched(path: &Path) -> bool {
    crate::vfs::is_remote(path) || inside(path)
}

/// The local copy of a file on a server or inside an archive ([`fetch`], [`crate::vfs::fetch`]).
pub fn local_copy(path: &Path, max: u64) -> io::Result<PathBuf> {
    if inside(path) { fetch(path, max) } else { crate::vfs::fetch(path, max) }
}

/// The message for a change refused inside an archive (rynas's `readOnlyToast`).
pub fn read_only_text() -> &'static str {
    tr("Archives open read-only: to change one, extract it")
}

/// Where `path` falls inside an archive: the archive file and the path inside it ("" for
/// its root). None for ordinary files and folders. Local paths are looked up on the disk
/// (the archive is the longest part of the path that exists, a file of an archive format);
/// on a server the parts named like archives are asked for, left to right.
pub fn locate(path: &Path) -> Option<(PathBuf, String)> {
    // the common case costs nothing: no part is named like an archive
    if !path.components().any(|c| format(&c.as_os_str().to_string_lossy()).is_some()) {
        return None;
    }
    if crate::vfs::is_remote(path) {
        if let Some(found) = archive_of(path) {
            return Some(found);
        }
        let (id, parts) = crate::vfs::split(path)?;
        for i in 0..parts.len() {
            if format(&parts[i]).is_none() {
                continue;
            }
            let at = crate::conns::join(&id, &parts[..=i]);
            match crate::vfs::stat(&at) {
                Ok(e) if e.kind == Kind::File => return Some((at, parts[i + 1..].join("/"))),
                Ok(e) if e.is_dir_like() => continue,
                _ => return None,
            }
        }
        return None;
    }
    let mut at = path;
    let mut rest = Vec::new();
    loop {
        match fs::symlink_metadata(at) {
            Ok(_) => {
                let name = at.file_name()?.to_string_lossy();
                let meta = fs::metadata(at).ok()?;
                if !meta.is_file() || format(&name).is_none() {
                    return None;
                }
                rest.reverse();
                return Some((at.to_path_buf(), rest.join("/")));
            }
            Err(_) => {
                rest.push(at.file_name()?.to_string_lossy().into_owned());
                at = at.parent()?;
            }
        }
    }
}

/// The biggest archive on a server that is fetched to be opened.
const REMOTE_MAX: u64 = 4 << 30;

/// The archive as a local file: itself, or for one on a server its copy in the cache.
pub fn local_archive(archive: &Path) -> io::Result<PathBuf> {
    if crate::vfs::is_remote(archive) { crate::vfs::fetch(archive, REMOTE_MAX) } else { Ok(archive.to_path_buf()) }
}

// ---- the tools ----

/// The programs `fmt` needs: the one that reads it and, for a compressed tar, the
/// decompressor GNU tar runs by name.
pub fn programs(fmt: Format) -> Vec<&'static str> {
    match fmt {
        Format::SevenZip => vec!["7z"],
        Format::Rar => vec!["unrar"],
        Format::Tar(flag) => {
            let filter = match flag {
                Some("-z") => Some("gzip"),
                Some("-j") => Some("bzip2"),
                Some("-J") => Some("xz"),
                Some("--zstd") => Some("zstd"),
                _ => None,
            };
            std::iter::once("tar").chain(filter).collect()
        }
    }
}

/// The first program `fmt` needs that is not installed.
pub fn missing(fmt: Format) -> Option<&'static str> {
    programs(fmt).into_iter().find(|p| !crate::open::has(p))
}

/// The message for an archive whose program is not installed.
pub fn tool_missing(program: &str) -> String {
    trf("{} is not installed", &[&program])
}

/// A tool's command: names read in UTF-8, nothing asked on the terminal.
pub fn tool(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env("LC_ALL", "C.UTF-8").env("LANG", "C.UTF-8");
    c.stdin(Stdio::null());
    c
}

fn format_of(archive: &Path) -> Option<Format> {
    format(&archive.file_name().unwrap_or_default().to_string_lossy())
}

// ---- the listing ----

type Key = (PathBuf, u64, i64, i64);
type Cached = Mutex<Vec<(Key, Arc<Vec<Member>>)>>;

/// The listings read, while their archives are unchanged (a big .tar.gz takes a while to
/// read through); the last few archives only.
fn cache() -> &'static Cached {
    static C: OnceLock<Cached> = OnceLock::new();
    C.get_or_init(Default::default)
}

const CACHED: usize = 16;

/// Everything in the archive `archive` (as shown), read from `local` (itself, or the copy of
/// a server's archive), from the cache while it is unchanged. An archive whose names are
/// encrypted is read with its password: without it, or with a wrong one, the stop is
/// recorded ([`lock_of`]).
pub fn members(archive: &Path, local: &Path) -> Result<Arc<Vec<Member>>, String> {
    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let meta = fs::metadata(local).map_err(|e| crate::fsx::describe(&e))?;
    let key = (local.to_path_buf(), meta.len(), meta.mtime(), meta.mtime_nsec());
    {
        let mut c = cache().lock().unwrap();
        if let Some(i) = c.iter().position(|(k, _)| *k == key) {
            let hit = c.remove(i);
            let list = hit.1.clone();
            c.push(hit);
            return Ok(list);
        }
    }
    let fmt = format(&name).ok_or_else(|| tr("Not an archive").to_string())?;
    let pw = password_for(archive, local);
    let list = match read_members(local, fmt, pw.as_deref()) {
        Ok(list) => Arc::new(list),
        Err(Unread::Password) => {
            let lock = if pw.is_some() { Lock::Wrong } else { Lock::Needed };
            if lock == Lock::Wrong {
                forget_password(archive);
            }
            locks().lock().unwrap().insert(archive.to_path_buf(), lock);
            encrypted().lock().unwrap().insert(archive.to_path_buf());
            return Err(lock_text(lock).into());
        }
        Err(Unread::Other(e)) => return Err(e),
    };
    locks().lock().unwrap().remove(archive);
    if list.iter().any(|m| m.encrypted) {
        encrypted().lock().unwrap().insert(archive.to_path_buf());
    }
    let mut c = cache().lock().unwrap();
    c.retain(|(k, _)| k.0 != key.0);
    c.push((key, list.clone()));
    if c.len() > CACHED {
        c.remove(0);
    }
    Ok(list)
}

/// The members of the archive at `archive` (a path as shown: local or on a server).
pub fn members_of(archive: &Path) -> Result<Arc<Vec<Member>>, String> {
    let local = local_archive(archive).map_err(|e| crate::vfs::describe(&e))?;
    members(archive, &local)
}

/// Why a listing could not be read.
enum Unread {
    /// the names are encrypted: no password, or a wrong one
    Password,
    Other(String),
}

fn read_members(archive: &Path, fmt: Format, pw: Option<&str>) -> Result<Vec<Member>, Unread> {
    if let Some(program) = missing(fmt) {
        return Err(Unread::Other(tool_missing(program)));
    }
    let mut cmd = match fmt {
        Format::SevenZip => {
            let mut c = tool("7z");
            c.args(["l", "-slt", "-ba", "-sccUTF-8"]);
            if pw.is_none() {
                // an empty password: 7z fails at once instead of asking
                c.arg("-p");
            }
            c.arg("--").arg(archive);
            c
        }
        Format::Rar => {
            let mut c = tool("unrar");
            c.arg("lt");
            if pw.is_none() {
                c.arg("-p-");
            }
            c.arg("--").arg(archive);
            c
        }
        Format::Tar(flag) => {
            let mut c = tool("tar");
            c.args(["-t", "-v", "--full-time", "--numeric-owner", "--quoting-style=literal"]);
            if let Some(f) = flag {
                c.arg(f);
            }
            c.arg("-f").arg(archive);
            c
        }
    };
    let program = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn(&mut cmd, pw).map_err(|_| Unread::Other(tool_missing(&program)))?;
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let errors = read_errors(&mut child);
    // a name that is not valid text does not end the list
    let lines = stdout.split(b'\n').map_while(Result::ok).map(|l| String::from_utf8_lossy(l.strip_suffix(b"\r").unwrap_or(&l)).into_owned());
    let list = match fmt {
        Format::SevenZip => parse_7z(lines),
        Format::Rar => parse_rar(lines),
        Format::Tar(_) => lines.filter_map(|l| parse_tar_line(&l)).collect(),
    };
    let status = child.wait().map_err(|e| Unread::Other(crate::fsx::describe(&e)))?;
    let err = errors.join().unwrap_or_default();
    // 7z returns 2 for an unsupported or damaged file; tar 2 for errors
    if !status.success() && list.is_empty() {
        if !matches!(fmt, Format::Tar(_)) && says_password(&err) {
            return Err(Unread::Password);
        }
        let why = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        return Err(Unread::Other(trf("Cannot read the archive: {}", &[&why])));
    }
    Ok(list)
}

fn normalise(raw: &str) -> String {
    let mut p = raw.replace('\\', "/");
    while let Some(r) = p.strip_prefix("./") {
        p = r.to_string();
    }
    p.trim_matches('/').to_string()
}

/// "2026-10-30 00:13:56[,fraction]" in local time.
fn local_time(date: &str, time: &str) -> i64 {
    let d: Vec<i32> = date.split('-').filter_map(|x| x.parse().ok()).collect();
    let t: Vec<i32> = time.split([':', ',', '.']).take(3).filter_map(|x| x.parse().ok()).collect();
    if d.len() != 3 || t.len() != 3 {
        return 0;
    }
    // SAFETY: a zeroed tm is valid; mktime only reads and normalises it
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = d[0] - 1900;
        tm.tm_mon = d[1] - 1;
        tm.tm_mday = d[2];
        tm.tm_hour = t[0];
        tm.tm_min = t[1];
        tm.tm_sec = t[2];
        tm.tm_isdst = -1;
        libc::mktime(&mut tm) as i64
    }
}

/// "drwxr-xr-x" → 0o755 (and the type letter).
fn mode_bits(s: &str) -> (char, u32) {
    let b = s.as_bytes();
    if b.len() < 10 {
        return ('-', 0);
    }
    let mut m = 0;
    for (i, c) in b[1..10].iter().enumerate() {
        if *c != b'-' {
            m |= 1 << (8 - i);
        }
    }
    (b[0] as char, m)
}

fn parse_7z(lines: impl Iterator<Item = String>) -> Vec<Member> {
    let mut out = Vec::new();
    let mut cur: BTreeMap<String, String> = BTreeMap::new();
    let mut flush = |cur: &mut BTreeMap<String, String>| {
        if let Some(raw) = cur.get("Path").cloned() {
            let attrs = cur.get("Attributes").cloned().unwrap_or_default();
            let unix = attrs.split_whitespace().find(|w| w.len() == 10);
            let (kind, mut mode) = unix.map(mode_bits).unwrap_or(('-', 0));
            let dir = cur.get("Folder").is_some_and(|f| f == "+") || attrs.starts_with('D') || kind == 'd';
            if mode == 0 {
                mode = if dir { 0o755 } else { 0o644 };
            }
            let (date, time) = cur.get("Modified").and_then(|m| m.split_once(' ')).unwrap_or(("", ""));
            out.push(Member {
                path: normalise(&raw),
                raw,
                dir,
                link: kind == 'l',
                size: cur.get("Size").and_then(|s| s.parse().ok()).unwrap_or(0),
                mtime: local_time(date, time),
                mode,
                encrypted: cur.get("Encrypted").is_some_and(|e| e == "+"),
            });
        }
        cur.clear();
    };
    for line in lines {
        if line.trim().is_empty() {
            flush(&mut cur);
        } else if let Some((k, v)) = line.split_once(" = ") {
            cur.insert(k.trim().to_string(), v.to_string());
        } else if let Some(k) = line.strip_suffix(" =") {
            cur.insert(k.trim().to_string(), String::new());
        }
    }
    flush(&mut cur);
    out
}

fn parse_rar(lines: impl Iterator<Item = String>) -> Vec<Member> {
    let mut out = Vec::new();
    let mut cur: BTreeMap<String, String> = BTreeMap::new();
    let mut flush = |cur: &mut BTreeMap<String, String>| {
        if let Some(raw) = cur.get("Name").cloned() {
            let kind = cur.get("Type").cloned().unwrap_or_default();
            let (letter, mut mode) = cur.get("Attributes").map(|a| mode_bits(a)).unwrap_or(('-', 0));
            let dir = kind == "Directory" || letter == 'd';
            if mode == 0 {
                mode = if dir { 0o755 } else { 0o644 };
            }
            let (date, time) = cur.get("mtime").and_then(|m| m.split_once(' ')).unwrap_or(("", ""));
            out.push(Member {
                path: normalise(&raw),
                raw,
                dir,
                link: kind.contains("link") || letter == 'l',
                size: cur.get("Size").and_then(|s| s.parse().ok()).unwrap_or(0),
                mtime: local_time(date, time),
                mode,
                encrypted: cur.get("Flags").is_some_and(|f| f.contains("encrypted")),
            });
        }
        cur.clear();
    };
    for line in lines {
        let Some((k, v)) = line.split_once(": ") else { continue };
        let k = k.trim();
        if k == "Name" {
            flush(&mut cur);
        }
        cur.insert(k.to_string(), v.trim_end().to_string());
    }
    flush(&mut cur);
    out
}

/// "-rw-r--r-- 0/0   2 2026-10-30 00:13:56 d/a b.txt"; links end in " -> target" or
/// " link to target".
fn parse_tar_line(line: &str) -> Option<Member> {
    let mut rest = line;
    let mut fields = Vec::new();
    for _ in 0..5 {
        rest = rest.trim_start();
        let end = rest.find(' ')?;
        fields.push(&rest[..end]);
        rest = &rest[end..];
    }
    let mut name = rest.strip_prefix(' ')?.to_string();
    let (kind, mode) = mode_bits(fields[0]);
    if kind == 'l' {
        if let Some(i) = name.find(" -> ") {
            name.truncate(i);
        }
    } else if kind == 'h'
        && let Some(i) = name.find(" link to ")
    {
        name.truncate(i);
    }
    Some(Member {
        path: normalise(&name),
        raw: name,
        dir: kind == 'd',
        link: kind == 'l',
        size: if kind == 'd' { 0 } else { fields[2].parse().unwrap_or(0) },
        mtime: local_time(fields[3], fields[4]),
        mode,
        encrypted: false,
    })
}

// ---- what a listing is made of ----

fn entry(dir: &Path, name: &str, kind: Kind, size: u64, mtime: i64, mode: u32) -> Entry {
    Entry {
        name: name.to_string(),
        path: dir.join(name),
        kind,
        link_dir: false,
        link_target: None,
        broken: false,
        size,
        mtime,
        atime: 0,
        btime: 0,
        mode: mode | if kind == Kind::Dir { libc::S_IFDIR } else { libc::S_IFREG },
        uid: 0,
        gid: 0,
        ino: 0,
        dev: 0,
        nlink: 1,
        rel: None,
        trash: None,
        marks: None,
    }
}

/// The items directly inside `inner` ("" for the root) as entries of the folder `dir`,
/// folders made up for the paths that only appear inside others.
pub fn children(members: &[Member], inner: &str, dir: &Path) -> Vec<Entry> {
    let prefix = if inner.is_empty() { String::new() } else { format!("{inner}/") };
    let mut seen: BTreeMap<String, Entry> = BTreeMap::new();
    for m in members {
        let Some(rest) = m.path.strip_prefix(&prefix) else { continue };
        if rest.is_empty() {
            continue;
        }
        match rest.split_once('/') {
            Some((name, _)) => {
                seen.entry(name.to_string()).or_insert_with(|| entry(dir, name, Kind::Dir, 0, m.mtime, 0o755));
            }
            None => {
                let kind = if m.dir {
                    Kind::Dir
                } else if m.link {
                    Kind::Link
                } else {
                    Kind::File
                };
                // a real entry wins over a made-up folder
                seen.insert(rest.to_string(), entry(dir, rest, kind, if m.dir { 0 } else { m.size }, m.mtime, m.mode));
            }
        }
    }
    seen.into_values().collect()
}

/// Whether `path` is a folder inside the archive ("" is the root).
pub fn is_dir(members: &[Member], path: &str) -> bool {
    path.is_empty()
        || members.iter().any(|m| m.path == path && m.dir)
        || members.iter().any(|m| m.path.len() > path.len() && m.path.starts_with(path) && m.path.as_bytes()[path.len()] == b'/')
}

pub fn find<'a>(members: &'a [Member], path: &str) -> Option<&'a Member> {
    members.iter().rev().find(|m| m.path == path && !m.dir)
}

/// Files, folders and bytes under `path` (a folder inside the archive).
pub fn usage(members: &[Member], path: &str) -> (u64, u64, u64) {
    let prefix = if path.is_empty() { String::new() } else { format!("{path}/") };
    let mut dirs = BTreeSet::new();
    let (mut files, mut bytes) = (0, 0);
    for m in members.iter().filter(|m| m.path.starts_with(&prefix) && m.path.len() > prefix.len()) {
        let rest = &m.path[prefix.len()..];
        // every folder on the way counts once
        let mut at = 0;
        while let Some(i) = rest[at..].find('/') {
            dirs.insert(&rest[..at + i]);
            at += i + 1;
        }
        if m.dir {
            dirs.insert(rest);
        } else {
            files += 1;
            bytes += m.size;
        }
    }
    (files, dirs.len() as u64, bytes)
}

/// The members a selection takes out: each one named and everything below the folders.
pub fn wanted<'a>(members: &'a [Member], picked: &[String]) -> Vec<&'a Member> {
    members
        .iter()
        .filter(|m| picked.iter().any(|sel| m.path == *sel || (m.path.starts_with(sel.as_str()) && m.path.as_bytes().get(sel.len()) == Some(&b'/'))))
        .collect()
}

/// The listing of `dir` when it is an archive or a folder inside one; None for any other
/// folder ([`crate::fsx::list`] reads those).
pub fn list(dir: &Path) -> Option<Listing> {
    let (archive, inner) = locate(dir)?;
    remember(&archive);
    Some(match members_of(&archive) {
        Ok(ms) if is_dir(&ms, &inner) => Listing { entries: children(&ms, &inner, dir), error: None },
        Ok(_) => Listing { entries: Vec::new(), error: Some(tr("Not a folder").into()) },
        Err(e) => {
            if let Some(lock) = lock_of(&archive) {
                ask(&archive, lock);
            }
            Listing { entries: Vec::new(), error: Some(e) }
        }
    })
}

/// The entry of an item inside an archive (a folder made up when only its contents are
/// stored).
pub fn stat(path: &Path) -> Option<Entry> {
    let (archive, inner) = archive_of(path).or_else(|| locate(path))?;
    if inner.is_empty() {
        return None;
    }
    let ms = members_of(&archive).ok()?;
    let dir = path.parent()?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    if let Some(m) = find(&ms, &inner) {
        return Some(entry(dir, &name, if m.link { Kind::Link } else { Kind::File }, m.size, m.mtime, m.mode));
    }
    let d = ms.iter().find(|m| m.path == inner && m.dir);
    is_dir(&ms, &inner).then(|| entry(dir, &name, Kind::Dir, 0, d.map_or(0, |m| m.mtime), d.map_or(0o755, |m| m.mode)))
}

/// A command that writes one member of the local archive `local` to its standard output.
/// `pw`: the password comes on its standard input ([`spawn`]); without, it fails at once
/// instead of asking.
pub fn cat(local: &Path, fmt: Format, member: &Member, pw: bool) -> Command {
    match fmt {
        Format::Rar => {
            let mut c = tool("unrar");
            c.args(["p", "-inul"]);
            if !pw {
                c.arg("-p-");
            }
            c.arg("--").arg(local).arg(&member.raw);
            c
        }
        Format::Tar(flag) => {
            let mut c = tool("tar");
            c.args(["-x", "-O"]);
            if let Some(f) = flag {
                c.arg(f);
            }
            c.arg("-f").arg(local).arg("--").arg(&member.raw);
            c
        }
        Format::SevenZip => {
            let mut c = tool("7z");
            c.args(["x", "-so", "-spd", "-sccUTF-8"]);
            if !pw {
                c.arg("-p");
            }
            c.arg("--").arg(local).arg(&member.raw);
            c
        }
    }
}

fn not_found() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, tr("Item not found in the archive"))
}

/// A local copy of a file inside an archive, to open it with an application or show it:
/// in the cache, taken out again when the archive changed. `max`: bigger files are refused.
pub fn fetch(path: &Path, max: u64) -> io::Result<PathBuf> {
    let (archive, inner) = archive_of(path).or_else(|| locate(path)).filter(|(_, i)| !i.is_empty()).ok_or_else(not_found)?;
    let fmt = format_of(&archive).ok_or_else(not_found)?;
    if let Some(p) = missing(fmt) {
        return Err(io::Error::new(io::ErrorKind::NotFound, tool_missing(p)));
    }
    let local = local_archive(&archive)?;
    let ms = match members(&archive, &local) {
        Ok(ms) => ms,
        Err(e) => {
            return Err(match lock_of(&archive) {
                Some(lock) => {
                    ask(&archive, lock);
                    locked_error(lock)
                }
                None => io::Error::other(e),
            });
        }
    };
    let m = find(&ms, &inner).ok_or_else(not_found)?;
    if m.size > max {
        return Err(io::Error::new(io::ErrorKind::FileTooLarge, trf("{} is too big to open from the archive", &[&crate::fsx::human(m.size)])));
    }
    let am = fs::metadata(&local)?;
    let key = {
        use xxhash_rust::xxh3::xxh3_64;
        format!("{:016x}", xxh3_64(format!("{}|{}|{}|{inner}", archive.display(), am.len(), am.mtime()).as_bytes()))
    };
    let name = inner.rsplit('/').next().unwrap_or(&inner).to_string();
    let dir = crate::config::cache_dir().join("ryfile/archive").join(key);
    let out = dir.join(&name);
    if fs::metadata(&out).is_ok_and(|x| x.len() == m.size) {
        return Ok(out);
    }
    let pw = password_for(&archive, &local);
    if m.encrypted && pw.is_none() {
        locks().lock().unwrap().insert(archive.clone(), Lock::Needed);
        ask(&archive, Lock::Needed);
        return Err(locked_error(Lock::Needed));
    }
    fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{name}.part"));
    let file = fs::File::create(&tmp)?;
    let mut cmd = cat(&local, fmt, m, pw.is_some());
    cmd.stdout(file).stderr(Stdio::piped());
    let mut child = spawn(&mut cmd, pw.as_deref())?;
    let errors = read_errors(&mut child);
    let status = child.wait()?;
    let err = errors.join().unwrap_or_default();
    if !status.success() {
        let _ = fs::remove_file(&tmp);
        // nothing left in the cache for a member that did not come out
        let _ = fs::remove_dir(&dir);
        if m.encrypted || says_password(&err) {
            let lock = if pw.is_some() { Lock::Wrong } else { Lock::Needed };
            if lock == Lock::Wrong {
                forget_password(&archive);
            }
            locks().lock().unwrap().insert(archive.clone(), lock);
            ask(&archive, lock);
            return Err(locked_error(lock));
        }
        return Err(io::Error::other(tr("Cannot take the file out of the archive")));
    }
    fs::rename(&tmp, &out)?;
    let t = libc::timespec { tv_sec: m.mtime, tv_nsec: 0 };
    if let Ok(c) = std::ffi::CString::new(out.as_os_str().as_encoded_bytes()) {
        // SAFETY: a valid C path and two timespecs
        unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [t, t].as_ptr(), 0) };
    }
    Ok(out)
}

/// The command that extracts the members named in the file `list` (one raw name a line)
/// of the local archive `local` into the folder `into`; it prints each name it takes out.
/// `pw`: the password comes on its standard input ([`spawn`]).
pub fn extract_command(local: &Path, fmt: Format, into: &Path, list: &Path, pw: bool) -> Command {
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    match fmt {
        Format::Rar => {
            let mut c = tool("unrar");
            c.args(["x", "-o+", "-y"]);
            if !pw {
                c.arg("-p-");
            }
            // a list after "--" would be taken for a file name
            c.arg(OsString::from_vec([b"-n@".as_slice(), list.as_os_str().as_bytes()].concat()));
            c.arg("--").arg(local).arg(OsString::from_vec([into.as_os_str().as_bytes(), b"/"].concat()));
            c
        }
        Format::Tar(flag) => {
            let mut c = tool("tar");
            c.args(["-x", "-v", "--no-same-owner", "--no-same-permissions"]);
            if let Some(flag) = flag {
                c.arg(flag);
            }
            c.arg("-f").arg(local).arg("-C").arg(into);
            c.args(["--no-recursion", "--verbatim-files-from", "-T"]).arg(list);
            c
        }
        Format::SevenZip => {
            let mut c = tool("7z");
            c.args(["x", "-y", "-bsp1", "-bb1", "-bse1", "-aoa", "-spd", "-scsUTF-8"]);
            if !pw {
                c.arg("-p");
            }
            c.arg(OsString::from_vec([b"-i@".as_slice(), list.as_os_str().as_bytes()].concat()));
            c.arg(OsString::from_vec([b"-o".as_slice(), into.as_os_str().as_bytes()].concat())).arg("--").arg(local);
            c
        }
    }
}

/// The member a line of an extracting tool names (7z: "- dir/file", " 45% 3 - dir/file";
/// unrar: "Extracting  <into>/dir/file   OK"; tar -v: the name), normalised. The tools
/// redraw their progress with \r and backspaces: the caller splits lines there too.
pub fn extracted_name(line: &str, fmt: Format, into: &Path) -> Option<String> {
    let line = line.trim();
    let name = match fmt {
        Format::Tar(_) => Some(line.to_string()),
        Format::Rar => {
            let r = line.strip_prefix("Extracting ")?.trim();
            if r.starts_with("from ") {
                return None;
            }
            let r = r.strip_suffix("OK").unwrap_or(r).trim_end();
            let base = format!("{}/", into.display());
            Some(r.strip_prefix(&base).unwrap_or(r).to_string())
        }
        Format::SevenZip => line.strip_prefix("- ").map(str::to_string).or_else(|| line.split_once(" - ").map(|(_, f)| f.to_string())),
    }?;
    let n = normalise(&name);
    (!n.is_empty()).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format("a.ZIP"), Some(Format::SevenZip));
        assert_eq!(format("a.iso"), Some(Format::SevenZip));
        assert_eq!(format("a.tar.gz"), Some(Format::Tar(Some("-z"))));
        assert_eq!(format("a.tar"), Some(Format::Tar(None)));
        assert_eq!(format("a.rar"), Some(Format::Rar));
        for name in ["a.tar.zst", "a.TAR.ZSTD", "a.tzst", "a.Tzstd"] {
            assert_eq!(format(name), Some(Format::Tar(Some("--zstd"))), "{name}");
        }
        assert_eq!(format("a.tbz"), Some(Format::Tar(Some("-j"))));
        // a compressed file, not an archive
        assert_eq!(format("a.zst"), None);
        assert_eq!(format("a.gz"), None);
        assert_eq!(format("a.txt"), None);
        assert_eq!(programs(Format::Tar(Some("--zstd"))), ["tar", "zstd"]);
        assert_eq!(programs(Format::Rar), ["unrar"]);
    }

    #[test]
    fn tar_lines() {
        let m = parse_tar_line("-rw-r--r-- 0/0               2 2026-10-30 00:13:56 ./d/a b.txt").unwrap();
        assert_eq!((m.path.as_str(), m.size, m.mode, m.dir), ("d/a b.txt", 2, 0o644, false));
        let d = parse_tar_line("drwxr-xr-x 1000/100         0 2026-10-30 00:13:56 d/").unwrap();
        assert_eq!((d.path.as_str(), d.dir, d.raw.as_str()), ("d", true, "d/"));
        let l = parse_tar_line("lrwxrwxrwx 0/0               0 2026-10-30 00:13:56 d/link -> a b.txt").unwrap();
        assert_eq!((l.path.as_str(), l.link), ("d/link", true));
    }

    #[test]
    fn sevenzip_blocks() {
        let text = "Path = d\nFolder = +\nSize = 0\nModified = 2026-10-30 00:13:56\nAttributes = D_ drwxr-xr-x\n\nPath = d/sub/è.txt\nFolder = -\nSize = 5\nModified = 2026-10-30 00:13:56\nAttributes = _ -rw-r--r--\nComment = \n";
        let list = parse_7z(text.lines().map(String::from));
        assert_eq!(list.len(), 2);
        assert!(list[0].dir);
        assert_eq!((list[1].path.as_str(), list[1].size, list[1].mode), ("d/sub/è.txt", 5, 0o644));
        let base = Path::new("/x/a.7z");
        let root = children(&list, "", base);
        assert_eq!(root.len(), 1);
        assert_eq!(root[0].path, base.join("d"));
        let d = children(&list, "d", &base.join("d"));
        assert_eq!((d[0].name.as_str(), d[0].kind), ("sub", Kind::Dir));
        assert!(is_dir(&list, "d/sub"));
        assert!(!is_dir(&list, "d/sub/è.txt"));
        assert_eq!(usage(&list, "d"), (1, 1, 5));
        assert_eq!(wanted(&list, &["d".into()]).len(), 2);
    }

    #[test]
    fn rar_blocks() {
        let text = "Archive: x.rar\nDetails: RAR 5\n\n        Name: d/a.txt\n        Type: File\n        Size: 2\n       mtime: 2026-10-30 00:13:56,000000000\n  Attributes: -rw-r--r--\n\n        Name: d\n        Type: Directory\n  Attributes: drwxr-xr-x\n";
        let list = parse_rar(text.lines().map(String::from));
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].path.as_str(), list[0].size), ("d/a.txt", 2));
        assert!(list[1].dir);
    }

    #[test]
    fn tool_lines() {
        let into = Path::new("/tmp/x");
        assert_eq!(extracted_name(" 41% 2      - d/sub/è.txt", Format::SevenZip, into).as_deref(), Some("d/sub/è.txt"));
        assert_eq!(extracted_name("- d/", Format::SevenZip, into).as_deref(), Some("d"));
        assert_eq!(extracted_name("Extracting  /tmp/x/d/a b.txt          ", Format::Rar, into).as_deref(), Some("d/a b.txt"));
        assert_eq!(extracted_name("Extracting  /tmp/x/d/a b.txt   OK", Format::Rar, into).as_deref(), Some("d/a b.txt"));
        assert_eq!(extracted_name("Extracting from x.rar", Format::Rar, into), None);
        assert_eq!(extracted_name("Creating    /tmp/x/d       OK", Format::Rar, into), None);
        assert_eq!(extracted_name("./d/a b.txt", Format::Tar(None), into).as_deref(), Some("d/a b.txt"));
    }

    #[test]
    fn locate_inside() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        fs::write(dir.join("x.zip"), b"PK").unwrap();
        fs::create_dir(dir.join("y.zip")).unwrap();
        assert_eq!(locate(&dir.join("x.zip/a/b")), Some((dir.join("x.zip"), "a/b".to_string())));
        assert_eq!(locate(&dir.join("x.zip")), Some((dir.join("x.zip"), String::new())));
        assert_eq!(locate(&dir.join("nothing/a")), None);
        // a folder named like an archive is a folder
        assert_eq!(locate(&dir.join("y.zip")), None);
        assert_eq!(locate(dir), None);
        remember(&dir.join("x.zip"));
        assert_eq!(archive_of(&dir.join("x.zip/a/b")), Some((dir.join("x.zip"), "a/b".to_string())));
        assert!(inside(&dir.join("x.zip/a")));
        assert!(!inside(&dir.join("x.zip")));
        assert!(in_archive(&dir.join("x.zip")));
        assert!(!in_archive(&dir.join("x.zipper")));
    }

    /// Takes the question asked for `archive`, if any (the tests run side by side: the
    /// others' questions stay).
    fn asked(archive: &Path) -> Option<bool> {
        let mut q = asks().lock().unwrap();
        let i = q.iter().position(|a| a.archive == archive)?;
        Some(q.remove(i).wrong)
    }

    #[test]
    fn encrypted_flags_parsed() {
        let text = "Path = a.txt\nFolder = -\nSize = 2\nEncrypted = +\n\nPath = d\nFolder = +\nEncrypted = -\n";
        let list = parse_7z(text.lines().map(String::from));
        assert!(list[0].encrypted);
        assert!(!list[1].encrypted);
        let text = "        Name: a.txt\n        Type: File\n       Flags: encrypted \n        Size: 2\n\n        Name: b.txt\n        Type: File\n";
        let list = parse_rar(text.lines().map(String::from));
        assert!(list[0].encrypted);
        assert!(!list[1].encrypted);
        assert!(says_password("ERROR: x.7z : Cannot open encrypted archive. Wrong password?"));
        assert!(says_password("The specified password is incorrect."));
        assert!(says_password("a.txt: Incorrect passphrase"));
        assert!(!says_password("ERROR: x.7z : Can not open the file as archive"));
    }

    /// Passwords go on standard input: never on the command line.
    #[test]
    fn passwords_stay_off_the_command_line() {
        let args = |c: &Command| c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let m = Member { path: "a".into(), raw: "a".into(), dir: false, link: false, size: 1, mtime: 0, mode: 0o644, encrypted: true };
        let (l, into, list) = (Path::new("/v/a.7z"), Path::new("/v/x"), Path::new("/v/x.list"));
        // without: an empty password, so the tool fails at once instead of asking
        assert!(args(&cat(l, Format::SevenZip, &m, false)).contains(&"-p".to_string()));
        assert!(args(&cat(l, Format::Rar, &m, false)).contains(&"-p-".to_string()));
        for fmt in [Format::SevenZip, Format::Rar] {
            assert!(args(&cat(l, fmt, &m, true)).iter().all(|a| !a.starts_with("-p")), "{fmt:?}");
            assert!(args(&extract_command(l, fmt, into, list, true)).iter().all(|a| !a.starts_with("-p")), "{fmt:?}");
        }
        assert!(args(&extract_command(l, Format::Rar, into, list, false)).contains(&"-p-".to_string()));
    }

    /// Archives made with a password: the names readable (7z, zip, rar) or encrypted too
    /// (7z -mhe, rar -hp). Without the password the archive asks for it, a wrong one asks
    /// again saying so, the right one opens it and takes a member out.
    #[test]
    fn password_archives() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        fs::create_dir_all(src.join("d")).unwrap();
        fs::write(src.join("d/a.txt"), "hello\n").unwrap();
        fs::write(src.join("top.txt"), "top\n").unwrap();
        let run = |c: &mut Command| c.current_dir(&src).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        let tries: [(&str, &str, &[&str], bool); 6] = [
            ("p.7z", "7z", &["a", "-bd", "-pSECRET", "../p.7z", "."], false),
            ("ph.7z", "7z", &["a", "-bd", "-pSECRET", "-mhe=on", "../ph.7z", "."], true),
            ("p.zip", "zip", &["-qr", "-P", "SECRET", "../p.zip", "."], false),
            ("pz.zip", "7z", &["a", "-bd", "-tzip", "-pSECRET", "../pz.zip", "."], false),
            ("p.rar", "rar", &["a", "-r", "-idq", "-pSECRET", "../p.rar", "."], false),
            ("ph.rar", "rar", &["a", "-r", "-idq", "-hpSECRET", "../ph.rar", "."], true),
        ];
        let mut tested = 0;
        for (name, prog, args, hidden) in tries {
            if !crate::open::has(prog) || !run(Command::new(prog).args(args)) || missing(format(name).unwrap()).is_some() {
                continue;
            }
            tested += 1;
            let a = t.path().join(name);
            let root = list(&a).unwrap();
            if hidden {
                // the names themselves are encrypted: nothing without the password
                assert_eq!(root.error.as_deref(), Some(lock_text(Lock::Needed)), "{name}");
                assert_eq!(lock_of(&a), Some(Lock::Needed), "{name}");
                assert_eq!(asked(&a), Some(false), "{name}");
                set_password(&a, "WRONG");
                assert_eq!(list(&a).unwrap().error.as_deref(), Some(lock_text(Lock::Wrong)), "{name}");
                assert_eq!(asked(&a), Some(true), "{name}");
                // a wrong password is not kept
                assert!(!has_password(&a), "{name}");
            } else {
                assert!(root.error.is_none(), "{name}: {:?}", root.error);
                assert!(wants_password(&a), "{name}");
                let err = fetch(&a.join("d/a.txt"), 1 << 20).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{name}");
                assert_eq!(asked(&a), Some(false), "{name}");
                set_password(&a, "WRONG");
                let err = fetch(&a.join("d/a.txt"), 1 << 20).unwrap_err();
                assert_eq!((err.kind(), err.to_string()), (io::ErrorKind::PermissionDenied, lock_text(Lock::Wrong).to_string()), "{name}");
                assert_eq!(asked(&a), Some(true), "{name}");
                assert!(!has_password(&a), "{name}");
            }
            set_password(&a, "SECRET");
            assert!(!wants_password(&a), "{name}");
            let root = list(&a).unwrap();
            assert!(root.error.is_none(), "{name}: {:?}", root.error);
            assert_eq!(lock_of(&a), None, "{name}");
            let mut names: Vec<_> = root.entries.iter().map(|e| e.name.clone()).collect();
            names.sort();
            assert_eq!(names, ["d", "top.txt"], "{name}");
            let got = fetch(&a.join("d/a.txt"), 1 << 20).unwrap();
            assert_eq!(fs::read_to_string(&got).unwrap(), "hello\n", "{name}");
            let _ = fs::remove_dir_all(got.parent().unwrap());
            // copied out: the members extracted with the password on standard input
            let ms = members_of(&a).unwrap();
            let out = t.path().join(format!("out-{name}"));
            fs::create_dir(&out).unwrap();
            let lst = t.path().join(format!("{name}.list"));
            fs::write(&lst, wanted(&ms, &["d".into()]).iter().map(|m| format!("{}\n", m.raw)).collect::<String>()).unwrap();
            let mut cmd = extract_command(&a, format(name).unwrap(), &out, &lst, true);
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
            assert!(spawn(&mut cmd, Some("SECRET")).unwrap().wait().unwrap().success(), "{name}");
            assert_eq!(fs::read_to_string(out.join("d/a.txt")).unwrap(), "hello\n", "{name}");
            assert!(!out.join("top.txt").exists(), "{name}");
        }
        assert!(tested > 0 || !crate::open::has("7z"));
    }

    /// Small archives of every kind made with the real tools (those installed), listed,
    /// browsed and one member taken out of each.
    #[test]
    fn real_archives() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        fs::create_dir_all(src.join("d/sub")).unwrap();
        fs::write(src.join("d/a b.txt"), "hello\n").unwrap();
        fs::write(src.join("d/sub/è.txt"), "xyz\n").unwrap();
        fs::write(src.join("top.txt"), "top\n").unwrap();
        let run = |c: &mut Command| c.current_dir(&src).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        let mut made = Vec::new();
        let tries: [(&str, &str, &[&str]); 5] = [
            ("x.zip", "zip", &["-qr", "../x.zip", "."]),
            ("x.7z", "7z", &["a", "-bd", "../x.7z", "."]),
            ("x.tar.gz", "tar", &["-czf", "../x.tar.gz", "."]),
            ("x.rar", "rar", &["a", "-r", "-idq", "../x.rar", "."]),
            ("x.iso", "bsdtar", &["-c", "--format=iso9660", "-f", "../x.iso", "."]),
        ];
        for (name, prog, args) in tries {
            if crate::open::has(prog) && run(Command::new(prog).args(args)) {
                made.push(name);
            }
        }
        for name in made {
            let a = t.path().join(name);
            if missing(format(name).unwrap()).is_some() {
                continue;
            }
            let root = list(&a).unwrap_or_else(|| panic!("{name}: not located"));
            assert!(root.error.is_none(), "{name}: {:?}", root.error);
            let mut names: Vec<_> = root.entries.iter().map(|e| (e.name.clone(), e.kind)).collect();
            names.sort_by(|a, b| a.0.cmp(&b.0));
            assert_eq!(names, [("d".to_string(), Kind::Dir), ("top.txt".to_string(), Kind::File)], "{name}");
            let sub = list(&a.join("d/sub")).unwrap();
            assert_eq!(sub.entries.len(), 1, "{name}");
            assert_eq!(sub.entries[0].name, "è.txt");
            assert_eq!(sub.entries[0].path, a.join("d/sub/è.txt"));
            assert_eq!(sub.entries[0].size, 4, "{name}");
            assert!(inside(&a.join("d")));
            let e = stat(&a.join("d/a b.txt")).unwrap();
            assert_eq!((e.kind, e.size), (Kind::File, 6), "{name}");
            assert_eq!(stat(&a.join("d")).unwrap().kind, Kind::Dir);
            let got = fetch(&a.join("d/sub/è.txt"), 1 << 20).unwrap();
            assert_eq!(fs::read_to_string(&got).unwrap(), "xyz\n", "{name}");
            // the copy in the cache goes: the test leaves nothing behind
            let _ = fs::remove_dir_all(got.parent().unwrap());
            assert!(list(&a.join("top.txt")).unwrap().error.is_some());
            // a folder and a file taken out together
            let ms = members_of(&a).unwrap();
            let want = wanted(&ms, &["d".into(), "top.txt".into()]);
            let out = t.path().join(format!("out-{name}"));
            fs::create_dir(&out).unwrap();
            let lst = t.path().join(format!("{name}.list"));
            fs::write(&lst, want.iter().map(|m| format!("{}\n", m.raw)).collect::<String>()).unwrap();
            let st = extract_command(&a, format(name).unwrap(), &out, &lst, false).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
            assert!(st.success(), "{name}");
            assert_eq!(fs::read_to_string(out.join("d/sub/è.txt")).unwrap(), "xyz\n", "{name}");
            assert_eq!(fs::read_to_string(out.join("top.txt")).unwrap(), "top\n", "{name}");
        }
    }
}
