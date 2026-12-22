//! The files of a transfer, one by one: what each has come to, the ones the user takes out,
//! the ones that failed and where they were going (to try them again).

use crate::jobs::Seen;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The list keeps this many files; of the others only the number.
const MAX: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileState {
    Waiting,
    Running,
    Done,
    Skipped,
    /// skipped without asking: its name was there already
    Exists,
    Failed,
}

pub struct Row {
    pub path: PathBuf,
    pub size: u64,
    pub state: FileState,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Files {
    pub rows: Vec<Row>,
    index: HashMap<PathBuf, usize>,
    /// files past the end of the list
    pub more: u64,
    /// taken out by the user before their turn
    skip: HashSet<PathBuf>,
    /// what failed and where it was going, folders included
    pub failed: Vec<(PathBuf, PathBuf)>,
    pub current: Option<usize>,
    /// of a move that copies: what has arrived and still has its original, all of it (the
    /// list may be shorter)
    pub copied: Vec<Copied>,
    tally: (u64, u64, u64),
    /// the rows before this one have had their turn
    next: usize,
}

/// A file copied by a move, its original as it was then.
#[derive(Clone)]
pub struct Copied {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub was: Seen,
}

/// A second try of what failed.
#[derive(Clone, Default)]
pub struct Retry {
    pub pairs: HashMap<PathBuf, PathBuf>,
    /// of a move: what was already copied and still has its original, removed once
    /// everything has arrived; and the folders to remove when left empty
    pub copied: Vec<Copied>,
    pub roots: Vec<PathBuf>,
}

impl Files {
    pub fn add(&mut self, path: &Path, size: u64) {
        if self.rows.len() >= MAX {
            self.more += 1;
            return;
        }
        self.index.insert(path.to_path_buf(), self.rows.len());
        self.rows.push(Row { path: path.to_path_buf(), size, state: FileState::Waiting, error: None });
    }

    pub fn set(&mut self, path: &Path, state: FileState) -> Option<&mut Row> {
        let i = *self.index.get(path)?;
        if state == FileState::Running {
            self.current = Some(i);
        }
        self.put(i, state);
        Some(&mut self.rows[i])
    }

    fn put(&mut self, i: usize, state: FileState) {
        for (s, add) in [(std::mem::replace(&mut self.rows[i].state, state), false), (state, true)] {
            let n = match s {
                FileState::Done => &mut self.tally.0,
                FileState::Skipped | FileState::Exists => &mut self.tally.1,
                FileState::Failed => &mut self.tally.2,
                FileState::Waiting | FileState::Running => continue,
            };
            *n = if add { *n + 1 } else { *n - 1 };
        }
    }

    /// Everything below `dir` that has not had its turn: the rows follow the order of the
    /// work, so they come next and together.
    pub fn set_below(&mut self, dir: &Path, state: FileState) {
        while self.rows.get(self.next).is_some_and(|r| r.state != FileState::Waiting) {
            self.next += 1;
        }
        let mut i = self.next;
        while self.rows.get(i).is_some_and(|r| r.path.starts_with(dir)) {
            if self.rows[i].state == FileState::Waiting {
                self.put(i, state);
            }
            i += 1;
        }
    }

    /// How many files are done, skipped and failed.
    pub fn tally(&self) -> (u64, u64, u64) {
        self.tally
    }

    /// (files over, files in all), folders left out; none when the list is not whole.
    pub fn counts(&self) -> Option<(u64, u64)> {
        let (a, b, c) = self.tally;
        (self.more == 0 && !self.rows.is_empty()).then_some((a + b + c, self.rows.len() as u64))
    }

    pub fn skips(&self, path: &Path) -> bool {
        self.skip.contains(path)
    }

    pub fn skips_below(&self, dir: &Path) -> bool {
        self.skip.iter().any(|p| p.starts_with(dir))
    }

    /// Takes a file out, or puts it back, while its turn has not come.
    pub fn toggle(&mut self, i: usize) {
        if let Some(r) = self.rows.get(i).filter(|r| r.state == FileState::Waiting)
            && !self.skip.remove(&r.path)
        {
            self.skip.insert(r.path.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_taken_out_only_before_its_turn() {
        let mut f = Files::default();
        f.add(Path::new("/a/x"), 1);
        f.add(Path::new("/a/y"), 1);
        f.toggle(0);
        assert!(f.skips(Path::new("/a/x")) && f.skips_below(Path::new("/a")) && !f.skips_below(Path::new("/b")));
        f.toggle(0);
        assert!(!f.skips(Path::new("/a/x")));
        f.set(Path::new("/a/y"), FileState::Running);
        f.toggle(1);
        assert!(!f.skips(Path::new("/a/y")));
        f.set_below(Path::new("/a"), FileState::Skipped);
        assert_eq!((f.rows[0].state, f.rows[1].state), (FileState::Skipped, FileState::Running));
        assert_eq!(f.tally(), (0, 1, 0));
        f.set(Path::new("/a/y"), FileState::Failed);
        f.set(Path::new("/a/y"), FileState::Done);
        assert_eq!((f.tally(), f.counts()), ((1, 1, 0), Some((2, 2))));
    }
}
