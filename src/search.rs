//! The advanced search (Ctrl+Alt+F), as Directory Opus's Find: the name (words, a glob or
//! a regular expression), the text inside the files, size, date, type, folders to skip.
//! `Criteria` is what the dialog edits and the config keeps under a name; `Matcher` is
//! it checked and ready, used by `walk` on the pane's loading thread.

use crate::fsx::{self, Entry};
use crate::i18n::{tr, trf};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// How the name is matched.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum NameMode {
    /// every word somewhere in the name, any case
    #[default]
    Words,
    /// wildcards * and ?, several patterns separated by ;
    Glob,
    Regex,
}

/// When the items were last changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum DateRange {
    #[default]
    Any,
    Today,
    Last7,
    Last30,
    ThisYear,
    /// between `after` and `before` (YYYY-MM-DD, both days included)
    Between,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum KindFilter {
    #[default]
    Both,
    Files,
    Folders,
}

/// What the dialog asks for, saved as typed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Criteria {
    pub name: String,
    pub name_mode: NameMode,
    pub content: String,
    pub match_case: bool,
    /// files bigger than this (MB) are not read for the text
    pub content_max_mb: u64,
    /// sizes as typed: "10 MB", "1.5 GiB", bytes when bare
    pub size_min: String,
    pub size_max: String,
    pub date: DateRange,
    pub after: String,
    pub before: String,
    pub kind: KindFilter,
    /// folder names not gone into, separated by , or ; (wildcards allowed)
    pub exclude: String,
    pub hidden: bool,
}

impl Default for Criteria {
    fn default() -> Self {
        Criteria {
            name: String::new(),
            name_mode: NameMode::Words,
            content: String::new(),
            match_case: false,
            content_max_mb: 50,
            size_min: String::new(),
            size_max: String::new(),
            date: DateRange::Any,
            after: String::new(),
            before: String::new(),
            kind: KindFilter::Both,
            exclude: ".git, node_modules, target".into(),
            hidden: false,
        }
    }
}

impl Criteria {
    /// What the path bar and the tab show for the search.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if !self.name.trim().is_empty() {
            parts.push(self.name.trim().to_string());
        }
        if !self.content.is_empty() {
            parts.push(format!("“{}”", self.content));
        }
        if parts.is_empty() { tr("Advanced search").into() } else { parts.join(" ") }
    }
}

/// Criteria saved under a name (config.toml, `saved_searches`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSearch {
    pub name: String,
    pub criteria: Criteria,
}

enum NameTest {
    Any,
    Words(Vec<String>),
    Globs(Vec<String>),
    Regex(regex::Regex),
}

enum ContentTest {
    /// the bytes as they are (match case)
    Exact(Box<memchr::memmem::Finder<'static>>),
    /// any case: a regex of the escaped text
    Fold(regex::bytes::Regex),
}

/// The criteria checked and compiled.
pub struct Matcher {
    name: NameTest,
    content: Option<ContentTest>,
    /// bytes kept from one chunk to the next, so a text across them is found
    overlap: usize,
    max_bytes: u64,
    size_min: Option<u64>,
    size_max: Option<u64>,
    after: Option<i64>,
    before: Option<i64>,
    kind: KindFilter,
    exclude: Vec<String>,
    hidden: bool,
}

/// A size as typed: "512", "10k", "10 MB", "1.5 GiB" (kB, MB… are 1000, KiB, MiB… 1024).
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_lowercase();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(s.len());
    let num: f64 = s[..split].replace(',', ".").parse().ok()?;
    let unit = s[split..].trim();
    let binary = unit.ends_with("ib");
    let base: f64 = if binary { 1024.0 } else { 1000.0 };
    let pow = match unit.chars().next() {
        None | Some('b') => 0,
        Some('k') => 1,
        Some('m') => 2,
        Some('g') => 3,
        Some('t') => 4,
        _ => return None,
    };
    let rest = unit.get(1..).unwrap_or("");
    if pow > 0 && !matches!(rest, "" | "b" | "ib") {
        return None;
    }
    Some((num * base.powi(pow)) as u64)
}

/// The local midnight of a day; the month and day may overflow (mktime carries them).
fn midnight(y: i32, m: i32, d: i32) -> Option<i64> {
    // SAFETY: a zeroed tm is valid; mktime only reads and normalises it
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = y - 1900;
    tm.tm_mon = m - 1;
    tm.tm_mday = d;
    tm.tm_isdst = -1;
    let t = unsafe { libc::mktime(&mut tm) };
    (t != -1).then_some(t)
}

/// Today's (year, month, day) here.
fn today(now: i64) -> (i32, i32, i32) {
    let t = now as libc::time_t;
    // SAFETY: localtime_r writes into the tm given
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

/// "YYYY-MM-DD" (or with / or .) → (year, month, day).
fn parse_date(s: &str) -> Option<(i32, i32, i32)> {
    let p: Vec<&str> = s.trim().split(['-', '/', '.']).collect();
    if p.len() != 3 {
        return None;
    }
    let (y, m, d) = (p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d) && y > 1900).then_some((y, m, d))
}

fn names(s: &str) -> Vec<String> {
    s.split([',', ';']).map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).collect()
}

impl Matcher {
    /// The criteria made ready; what is wrong in them, said plainly. `now` is the time in
    /// seconds the date presets count from.
    pub fn new(c: &Criteria, now: i64) -> Result<Matcher, String> {
        let q = c.name.trim();
        let name = if q.is_empty() {
            NameTest::Any
        } else {
            match c.name_mode {
                NameMode::Words => NameTest::Words(q.split_whitespace().map(str::to_lowercase).collect()),
                NameMode::Glob => NameTest::Globs(names(q)),
                NameMode::Regex => {
                    NameTest::Regex(regex::RegexBuilder::new(q).case_insensitive(true).build().map_err(|_| trf("Invalid regular expression: {}", &[&q]))?)
                }
            }
        };
        let (content, overlap) = if c.content.is_empty() {
            (None, 0)
        } else if c.match_case {
            let b = c.content.as_bytes().to_vec();
            (Some(ContentTest::Exact(Box::new(memchr::memmem::Finder::new(&b).into_owned()))), b.len())
        } else {
            let re = regex::bytes::RegexBuilder::new(&regex::escape(&c.content)).case_insensitive(true).build().map_err(|e| e.to_string())?;
            // a letter of another case may take more bytes (K and the kelvin sign)
            (Some(ContentTest::Fold(re)), c.content.len() * 3)
        };
        let size = |s: &str| -> Result<Option<u64>, String> {
            if s.trim().is_empty() { Ok(None) } else { parse_size(s).map(Some).ok_or_else(|| trf("Invalid size: {}", &[&s.trim()])) }
        };
        let (y, m, d) = today(now);
        let date = |s: &str| parse_date(s).ok_or_else(|| trf("Invalid date: {} (YYYY-MM-DD)", &[&s.trim()]));
        let (after, before) = match c.date {
            DateRange::Any => (None, None),
            DateRange::Today => (midnight(y, m, d), None),
            DateRange::Last7 => (Some(now - 7 * 86400), None),
            DateRange::Last30 => (Some(now - 30 * 86400), None),
            DateRange::ThisYear => (midnight(y, 1, 1), None),
            DateRange::Between => {
                let a = if c.after.trim().is_empty() {
                    None
                } else {
                    let (y, m, d) = date(&c.after)?;
                    midnight(y, m, d)
                };
                // the day of "before" is included: up to the next midnight
                let b = if c.before.trim().is_empty() {
                    None
                } else {
                    let (y, m, d) = date(&c.before)?;
                    midnight(y, m, d + 1)
                };
                (a, b)
            }
        };
        Ok(Matcher {
            name,
            content,
            overlap,
            max_bytes: c.content_max_mb.max(1) * 1_000_000,
            size_min: size(&c.size_min)?,
            size_max: size(&c.size_max)?,
            after,
            before,
            kind: c.kind,
            exclude: names(&c.exclude),
            hidden: c.hidden,
        })
    }

    pub fn has_content(&self) -> bool {
        self.content.is_some()
    }

    /// Whether the walk goes into a folder of this name.
    pub fn descend(&self, name: &str) -> bool {
        (self.hidden || !name.starts_with('.')) && !self.exclude.iter().any(|x| if x.contains(['*', '?']) { fsx::glob_match(x, name) } else { x == name })
    }

    fn name_ok(&self, name: &str) -> bool {
        match &self.name {
            NameTest::Any => true,
            NameTest::Words(w) => {
                let n = name.to_lowercase();
                w.iter().all(|w| n.contains(w.as_str()))
            }
            NameTest::Globs(g) => g.iter().any(|g| fsx::glob_match(g, name)),
            NameTest::Regex(r) => r.is_match(name),
        }
    }

    /// Everything but the text inside: name, type, size, date, hidden. A folder has no
    /// size or text, so it does not match when either is asked for.
    pub fn meta_ok(&self, name: &str, is_dir: bool, size: u64, mtime: i64) -> bool {
        let sized = self.size_min.is_some() || self.size_max.is_some();
        let kind = match self.kind {
            KindFilter::Both => true,
            KindFilter::Files => !is_dir,
            KindFilter::Folders => is_dir,
        };
        kind && !(is_dir && (sized || self.content.is_some()))
            && (self.hidden || !name.starts_with('.'))
            && self.size_min.is_none_or(|m| size >= m)
            && self.size_max.is_none_or(|m| size <= m)
            && self.after.is_none_or(|a| mtime >= a)
            && self.before.is_none_or(|b| mtime < b)
            && self.name_ok(name)
    }

    /// Whether a local file holds the text: read in chunks, a file with a NUL byte (binary)
    /// or over the size limit is left out.
    pub fn content_ok(&self, path: &Path, size: u64, cancel: &AtomicBool) -> bool {
        let Some(test) = &self.content else { return true };
        if size > self.max_bytes {
            return false;
        }
        let Ok(mut f) = std::fs::File::open(path) else { return false };
        const CHUNK: usize = 256 * 1024;
        let mut buf = vec![0u8; CHUNK + self.overlap];
        let mut kept = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            let n = match f.read(&mut buf[kept..]) {
                Ok(0) => return false,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return false,
            };
            let fresh = &buf[kept..kept + n];
            if memchr::memchr(0, fresh).is_some() {
                return false;
            }
            let hay = &buf[..kept + n];
            let hit = match test {
                ContentTest::Exact(f) => f.find(hay).is_some(),
                ContentTest::Fold(r) => r.is_match(hay),
            };
            if hit {
                return true;
            }
            let keep = self.overlap.min(hay.len());
            let len = hay.len();
            buf.copy_within(len - keep..len, 0);
            kept = keep;
        }
    }
}

/// Walks `root` and gives `found` every item that matches, with the folder it is in;
/// `found` returns false to stop. `seen` counts the items looked at. Content is looked for
/// in local files only.
pub fn walk(root: &Path, m: &Matcher, cancel: &AtomicBool, seen: &AtomicUsize, mut found: impl FnMut(Entry, &Path) -> bool) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let remote = crate::vfs::is_remote(&dir) || crate::arcfs::in_archive(&dir);
        let items: Vec<(Entry, bool)> = if remote {
            fsx::list(&dir).entries.into_iter().map(|e| (e, false)).collect()
        } else {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            rd.flatten()
                .filter_map(|item| {
                    let meta = item.metadata().ok()?;
                    let file = meta.is_file();
                    Some((Entry::from_meta(item.path(), item.file_name().to_string_lossy().into_owned(), &meta), file))
                })
                .collect()
        };
        for (e, local_file) in items {
            seen.fetch_add(1, Ordering::Relaxed);
            let is_dir = e.kind == fsx::Kind::Dir;
            if is_dir {
                // a folder skipped is not listed either; pseudo file systems stay out
                if !m.descend(&e.name) {
                    continue;
                }
                if !(dir == Path::new("/") && matches!(e.name.as_str(), "proc" | "sys" | "dev" | "run")) {
                    stack.push(e.path.clone());
                }
            }
            if !m.meta_ok(&e.name, is_dir, e.size, e.mtime) {
                continue;
            }
            if m.has_content() && !(local_file && m.content_ok(&e.path, e.size, cancel)) {
                continue;
            }
            if !found(e, &dir) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(root: &Path, c: &Criteria) -> Vec<String> {
        let m = Matcher::new(c, now()).unwrap();
        let mut out = Vec::new();
        walk(root, &m, &AtomicBool::new(false), &AtomicUsize::new(0), |e, _| {
            out.push(e.name);
            true
        });
        out.sort();
        out
    }

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
    }

    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        std::fs::create_dir_all(r.join("sub/deeper")).unwrap();
        std::fs::create_dir_all(r.join(".git")).unwrap();
        std::fs::create_dir_all(r.join("node_modules/pkg")).unwrap();
        std::fs::write(r.join("Movie One.mkv"), vec![b'x'; 2000]).unwrap();
        std::fs::write(r.join("sub/notes.txt"), "Hello World\nsecond line").unwrap();
        std::fs::write(r.join("sub/deeper/other.TXT"), "nothing here").unwrap();
        std::fs::write(r.join("sub/blob.bin"), b"hello\0world").unwrap();
        std::fs::write(r.join(".hidden.txt"), "hello").unwrap();
        std::fs::write(r.join(".git/config.txt"), "hello").unwrap();
        std::fs::write(r.join("node_modules/pkg/index.txt"), "hello").unwrap();
        t
    }

    #[test]
    fn names_words_glob_regex() {
        let t = tree();
        let c = |name: &str, mode| Criteria { name: name.into(), name_mode: mode, ..Default::default() };
        assert_eq!(run(t.path(), &c("one movie", NameMode::Words)), ["Movie One.mkv"]);
        assert_eq!(run(t.path(), &c("*.txt", NameMode::Glob)), ["notes.txt", "other.TXT"]);
        assert_eq!(run(t.path(), &c("*.mkv; *.bin", NameMode::Glob)), ["Movie One.mkv", "blob.bin"]);
        assert_eq!(run(t.path(), &c("^(notes|other)\\.", NameMode::Regex)), ["notes.txt", "other.TXT"]);
        assert!(Matcher::new(&c("(", NameMode::Regex), 0).is_err());
    }

    #[test]
    fn content_skips_binary_and_follows_case() {
        let t = tree();
        let mut c = Criteria { content: "hello world".into(), ..Default::default() };
        assert_eq!(run(t.path(), &c), ["notes.txt"]);
        c.match_case = true;
        assert!(run(t.path(), &c).is_empty());
        c.content = "Hello World".into();
        assert_eq!(run(t.path(), &c), ["notes.txt"]);
        // folders never match a text
        c.kind = KindFilter::Folders;
        assert!(run(t.path(), &c).is_empty());
    }

    #[test]
    fn content_across_chunks_and_size_limit() {
        let t = tempfile::tempdir().unwrap();
        let mut big = vec![b'a'; 256 * 1024 - 3];
        big.extend_from_slice(b"NEEDLE");
        std::fs::write(t.path().join("big.txt"), &big).unwrap();
        let c = Criteria { content: "needle".into(), ..Default::default() };
        assert_eq!(run(t.path(), &c), ["big.txt"]);
        let c = Criteria { content: "NEEDLE".into(), match_case: true, ..Default::default() };
        assert_eq!(run(t.path(), &c), ["big.txt"]);
        let m = Matcher::new(&Criteria { content: "needle".into(), content_max_mb: 1, ..Default::default() }, 0).unwrap();
        assert!(!m.content_ok(&t.path().join("big.txt"), 2_000_000, &AtomicBool::new(false)));
    }

    #[test]
    fn exclusions_hidden_type_size_date() {
        let t = tree();
        let all = Criteria { name: "*.txt".into(), name_mode: NameMode::Glob, ..Default::default() };
        assert_eq!(run(t.path(), &all), ["notes.txt", "other.TXT"]);
        let c = Criteria { hidden: true, exclude: String::new(), ..all.clone() };
        assert_eq!(run(t.path(), &c), [".hidden.txt", "config.txt", "index.txt", "notes.txt", "other.TXT"]);
        let c = Criteria { hidden: true, ..all.clone() };
        assert_eq!(run(t.path(), &c), [".hidden.txt", "notes.txt", "other.TXT"]);
        let c = Criteria { exclude: "dee*".into(), ..all.clone() };
        assert_eq!(run(t.path(), &c), ["index.txt", "notes.txt"]);
        let c = Criteria { kind: KindFilter::Folders, ..Default::default() };
        assert_eq!(run(t.path(), &c), ["deeper", "sub"]);
        let c = Criteria { kind: KindFilter::Files, size_min: "1k".into(), ..Default::default() };
        assert_eq!(run(t.path(), &c), ["Movie One.mkv"]);
        let c = Criteria { size_max: "11".into(), kind: KindFilter::Files, ..Default::default() };
        assert_eq!(run(t.path(), &c), ["blob.bin"]);
        assert!(Matcher::new(&Criteria { size_min: "ten".into(), ..Default::default() }, 0).is_err());
        // everything was written just now
        let c = Criteria { date: DateRange::Today, kind: KindFilter::Files, name: "notes".into(), ..Default::default() };
        assert_eq!(run(t.path(), &c), ["notes.txt"]);
        let c = Criteria { date: DateRange::Between, before: "2001-01-01".into(), ..Default::default() };
        assert!(run(t.path(), &c).is_empty());
        let c = Criteria { date: DateRange::Between, after: "2001-01-01".into(), name: "notes".into(), ..Default::default() };
        assert_eq!(run(t.path(), &c), ["notes.txt"]);
        assert!(Matcher::new(&Criteria { date: DateRange::Between, after: "yesterday".into(), ..Default::default() }, 0).is_err());
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("512"), Some(512));
        assert_eq!(parse_size("10k"), Some(10_000));
        assert_eq!(parse_size("10 MB"), Some(10_000_000));
        assert_eq!(parse_size("1,5 GiB"), Some(1_610_612_736));
        assert_eq!(parse_size("2 KiB"), Some(2048));
        assert_eq!(parse_size("3 x"), None);
        assert_eq!(parse_size(""), None);
    }

    #[test]
    fn saved_round_trip() {
        let s = SavedSearch { name: "videos".into(), criteria: Criteria { name: "*.mkv".into(), name_mode: NameMode::Glob, ..Default::default() } };
        let back: SavedSearch = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
