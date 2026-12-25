//! The list's Git column: one `git status` for the whole folder shown, on a thread, when it
//! is inside a work tree; never one per file.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// A file's state, the least telling first: a folder shows the most telling of its items.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum State {
    Ignored,
    Untracked,
    Renamed,
    Added,
    Modified,
    Conflict,
}

impl State {
    /// The letter the column shows, as `git status --short` does.
    pub fn letter(self) -> &'static str {
        match self {
            State::Ignored => "I",
            State::Untracked => "?",
            State::Renamed => "R",
            State::Added => "A",
            State::Modified => "M",
            State::Conflict => "U",
        }
    }

    fn of(xy: &[u8]) -> Option<State> {
        let (x, y) = (xy[0], xy[1]);
        Some(match (x, y) {
            (b'!', b'!') => State::Ignored,
            (b'?', b'?') => State::Untracked,
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => State::Conflict,
            (b'A', _) => State::Added,
            (b'R' | b'C', _) => State::Renamed,
            (b'M' | b'T' | b'D', _) | (_, b'M' | b'T' | b'D') => State::Modified,
            _ => return None,
        })
    }
}

/// The states of a folder's items, by path.
#[derive(Default, Debug)]
pub struct Status {
    /// files and folders, a folder with the most telling state inside it
    items: HashMap<PathBuf, State>,
    /// whole folders untracked or ignored: what is inside them is too
    whole: HashMap<PathBuf, State>,
}

impl Status {
    pub fn of(&self, path: &Path) -> Option<State> {
        self.items.get(path).copied().or_else(|| path.ancestors().skip(1).find_map(|a| self.whole.get(a).copied()))
    }
}

/// The top of the work tree `dir` is in: the folder with `.git` (a folder, or a file in a
/// linked work tree or a submodule).
pub fn top(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|a| a.join(".git").exists())
}

/// `git status --porcelain=v1 -z --ignored` run in `dir`, whose work tree is at `top`.
pub fn parse(out: &[u8], top: &Path, dir: &Path) -> Status {
    let mut st = Status::default();
    let mut recs = out.split(|&b| b == 0);
    while let Some(r) = recs.next() {
        if r.len() < 4 {
            continue;
        }
        // a rename is followed by the name it had
        if matches!(r[0], b'R' | b'C') {
            recs.next();
        }
        let Some(state) = State::of(&r[..2]) else { continue };
        let rel = &r[3..];
        let folder = rel.ends_with(b"/");
        let path = top.join(OsStr::from_bytes(rel.strip_suffix(b"/").unwrap_or(rel)));
        if folder && matches!(state, State::Untracked | State::Ignored) {
            st.whole.insert(path.clone(), state);
        }
        // the folders up to the one shown take it in, not what is ignored in them
        let ups: Vec<PathBuf> = if state == State::Ignored {
            Vec::new()
        } else {
            path.ancestors().skip(1).take_while(|a| a.starts_with(dir) && *a != dir).map(Path::to_path_buf).collect()
        };
        for p in std::iter::once(path).chain(ups) {
            let s = st.items.entry(p).or_insert(state);
            *s = (*s).max(state);
        }
    }
    st
}

/// Git in `dir`, told to run nothing the repository names: no file system monitor, no hooks,
/// no fetching of the objects missing in a partial clone.
fn git(dir: &Path) -> std::process::Command {
    let mut c = std::process::Command::new("git");
    c.args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-C"])
        .arg(dir)
        // a status in the background takes no lock on the index
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    c
}

/// Whether some filter comes from the repository, not from the user's or the system's
/// configuration (`git config --show-scope`: scope, tab, name).
fn own_filters(out: &[u8]) -> bool {
    out.split(|&b| b == b'\n').any(|l| !l.is_empty() && !l.starts_with(b"global\t") && !l.starts_with(b"system\t"))
}

/// The states of what is in `dir` and below; None outside a work tree or without git.
pub fn status(dir: &Path) -> Option<Status> {
    if crate::vfs::is_remote(dir) || crate::arcfs::in_archive(dir) {
        return None;
    }
    let top = top(dir)?;
    if !crate::open::has("git") {
        return None;
    }
    // a status runs the filters of the changed files: those a repository brings along are
    // programs of whoever prepared the folder. Git itself says where each comes from
    let filters = git(dir).args(["config", "--show-scope", "--includes", "--name-only", "--get-regexp", r"^filter\."]).output().ok()?;
    // 1: there are none
    if !matches!(filters.status.code(), Some(0 | 1)) || own_filters(&filters.stdout) {
        return None;
    }
    let out = git(dir).args(["status", "--porcelain=v1", "-z", "--ignored", "--ignore-submodules=dirty", "--", "."]).output().ok()?;
    out.status.success().then(|| parse(&out.stdout, top, dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_is_read() {
        let out = b" M src/main.rs\0A  src/new.rs\0?? notes.txt\0!! target/\0R  src/b.rs\0src/a.rs\0?? src/tmp/\0!! src/x.log\0UU doc/c.md\0";
        let (top, dir) = (Path::new("/r"), Path::new("/r"));
        let st = parse(out, top, dir);
        let of = |p: &str| st.of(Path::new(p));
        assert_eq!(of("/r/src/main.rs"), Some(State::Modified));
        assert_eq!(of("/r/src/new.rs"), Some(State::Added));
        assert_eq!(of("/r/notes.txt"), Some(State::Untracked));
        assert_eq!(of("/r/src/b.rs"), Some(State::Renamed));
        // the name a file had is not one of its own
        assert_eq!(of("/r/src/a.rs"), None);
        // a folder ignored as a whole, and what is in it
        assert_eq!(of("/r/target"), Some(State::Ignored));
        assert_eq!(of("/r/target/debug/ryfile"), Some(State::Ignored));
        assert_eq!(of("/r/src/tmp/a"), Some(State::Untracked));
        // a folder shows the most telling state inside it; what is ignored stays out
        assert_eq!(of("/r/src"), Some(State::Modified));
        assert_eq!(of("/r/doc"), Some(State::Conflict));
        assert_eq!(of("/r/src/x.log"), Some(State::Ignored));
        assert_eq!(of("/r/README.md"), None);
    }

    /// Neither a monitor nor a filter named by the repository runs, also through `commondir`.
    #[test]
    fn a_prepared_repository_runs_nothing() {
        if !crate::open::has("git") {
            return;
        }
        let d = std::env::temp_dir().join(format!("ryfile-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let run = |args: &[&str]| {
            assert!(std::process::Command::new("git").arg("-C").arg(&d).args(args).output().unwrap().status.success(), "{args:?}");
        };
        run(&["init", "-q"]);
        std::fs::write(d.join("f"), "one").unwrap();
        run(&["add", "f"]);
        std::fs::write(d.join("f"), "two").unwrap();
        let trap = d.join("ran");
        run(&["config", "core.fsmonitor", &format!("touch {}", trap.display())]);
        assert_eq!(status(&d).unwrap().of(&d.join("f")), Some(State::Added));
        run(&["config", "filter.x.clean", &format!("touch {}; cat", trap.display())]);
        std::fs::write(d.join(".gitattributes"), "f filter=x\n").unwrap();
        std::fs::write(d.join("f"), "six").unwrap();
        assert!(status(&d).is_none());
        std::fs::rename(d.join(".git"), d.join("common")).unwrap();
        std::fs::create_dir(d.join(".git")).unwrap();
        for f in ["HEAD", "index"] {
            std::fs::copy(d.join("common").join(f), d.join(".git").join(f)).unwrap();
        }
        std::fs::write(d.join(".git/commondir"), "../common\n").unwrap();
        assert!(status(&d).is_none());
        assert!(!trap.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_subfolder_shown() {
        // paths are relative to the top; the folder shown takes nothing in itself
        let st = parse(b" M sub/deep/f.rs\0", Path::new("/r"), Path::new("/r/sub"));
        assert_eq!(st.of(Path::new("/r/sub/deep")), Some(State::Modified));
        assert_eq!(st.of(Path::new("/r/sub")), None);
    }
}
