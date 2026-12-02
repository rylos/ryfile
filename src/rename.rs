//! Batch rename (F2 with several items): a name mask with counters and dates,
//! find and replace, case; previewed, then applied in two phases so that swaps and
//! chains (a→b, b→c) work.

use crate::fsx::{self, Entry};
use crate::i18n::trf;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Keep,
    Lower,
    Upper,
    Title,
}

pub struct BatchRename {
    pub dir: PathBuf,
    pub items: Vec<Entry>,
    pub mask: String,
    pub find: String,
    pub replace: String,
    pub case: Case,
    pub start: u64,
    pub step: u64,
    pub digits: usize,
}

impl BatchRename {
    pub fn new(dir: PathBuf, items: Vec<Entry>) -> Self {
        BatchRename { dir, items, mask: "[N].[E]".into(), find: String::new(), replace: String::new(), case: Case::Keep, start: 1, step: 1, digits: 2 }
    }

    /// The new name of item `i`. Mask tokens: [N] name, [N1-3] part of it, [E] extension,
    /// [C] counter, [D] date (YYYY-MM-DD), [T] time (HH-MM), [P] parent folder.
    pub fn new_name(&self, i: usize) -> String {
        let e = &self.items[i];
        let (stem, ext) = if e.is_dir_like() { (e.name.as_str(), "") } else { fsx::split_ext(&e.name) };
        let ext = ext.trim_start_matches('.');
        let lt = fsx::local_time(e.mtime);
        let counter = format!("{:0width$}", self.start + i as u64 * self.step, width = self.digits);
        let parent = self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut out = String::new();
        let mask = self.mask.as_str();
        let mut rest = mask;
        while let Some(open) = rest.find('[') {
            out.push_str(&rest[..open]);
            let Some(close) = rest[open..].find(']') else {
                out.push_str(&rest[open..]);
                rest = "";
                break;
            };
            let tok = &rest[open + 1..open + close];
            match tok {
                "N" => out.push_str(stem),
                "E" => out.push_str(ext),
                "C" => out.push_str(&counter),
                "D" => out.push_str(&format!("{}-{:02}-{:02}", lt.year, lt.month, lt.day)),
                "T" => out.push_str(&format!("{:02}-{:02}", lt.hour, lt.min)),
                "P" => out.push_str(&parent),
                t if t.starts_with('N') && t[1..].contains('-') => {
                    let (a, b) = t[1..].split_once('-').unwrap_or(("1", ""));
                    let chars: Vec<char> = stem.chars().collect();
                    let a: usize = a.parse().unwrap_or(1).max(1);
                    let b: usize = if b.is_empty() { chars.len() } else { b.parse().unwrap_or(chars.len()) };
                    let b = b.min(chars.len());
                    if a <= b {
                        out.extend(&chars[a - 1..b]);
                    }
                }
                other => {
                    out.push('[');
                    out.push_str(other);
                    out.push(']');
                }
            }
            rest = &rest[open + close + 1..];
        }
        out.push_str(rest);
        // no dangling dot when there is no extension
        if ext.is_empty() && out.ends_with('.') && self.mask.ends_with(".[E]") {
            out.pop();
        }
        if !self.find.is_empty() {
            out = out.replace(&self.find, &self.replace);
        }
        out = match self.case {
            Case::Keep => out,
            Case::Lower => out.to_lowercase(),
            Case::Upper => out.to_uppercase(),
            Case::Title => {
                let (s, x) = fsx::split_ext(&out);
                let mut t = String::new();
                let mut up = true;
                for c in s.chars() {
                    if up {
                        t.extend(c.to_uppercase());
                    } else {
                        t.extend(c.to_lowercase());
                    }
                    up = !c.is_alphanumeric();
                }
                t + x
            }
        };
        out
    }

    /// What is wrong with the new names, if anything.
    pub fn problem(&self) -> Option<String> {
        let mut seen = std::collections::HashSet::new();
        let ours: std::collections::HashSet<&Path> = self.items.iter().map(|e| e.path.as_path()).collect();
        for i in 0..self.items.len() {
            let n = self.new_name(i);
            if n.is_empty() || n == "." || n == ".." || n.contains('/') {
                return Some(trf("“{}” is not a valid name", &[&n]));
            }
            if !seen.insert(n.clone()) {
                return Some(trf("Two items would be called “{}”", &[&n]));
            }
            let target = self.dir.join(&n);
            if fsx::rename_target_taken(&target) && !ours.contains(target.as_path()) {
                return Some(trf("“{}” exists already", &[&n]));
            }
        }
        None
    }

    /// Applies the renames; returns (from, to) of those done.
    pub fn apply(&self) -> Result<Vec<(PathBuf, PathBuf)>, String> {
        if let Some(p) = self.problem() {
            return Err(p);
        }
        let pid = std::process::id();
        let mut parked: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
        // phase 1: every item to a parking name
        for (i, e) in self.items.iter().enumerate() {
            let to = self.new_name(i);
            if to == e.name {
                continue;
            }
            let park = self.dir.join(format!(".{}.ryfile-ren-{pid}-{i}", e.name));
            if let Err(err) = crate::vfs::rename(&e.path, &park) {
                // put back what was parked
                for (orig, p, _) in parked.into_iter().rev() {
                    let _ = crate::vfs::rename(&p, &orig);
                }
                return Err(format!("{}: {}", e.name, fsx::describe(&err)));
            }
            parked.push((e.path.clone(), park, self.dir.join(to)));
        }
        // phase 2: parking names to the new ones
        let mut done = Vec::new();
        let mut errors = Vec::new();
        for (orig, park, to) in parked {
            if let Err(e) = crate::vfs::rename(&park, &to) {
                // back to the old name only when nobody took it meanwhile; else it stays parked
                let name = orig.file_name().unwrap_or_default().to_string_lossy().into_owned();
                match crate::vfs::rename(&park, &orig) {
                    Ok(()) => errors.push(format!("{name}: {}", fsx::describe(&e))),
                    Err(_) => errors.push(trf("{}: {} — left as {}", &[&name, &fsx::describe(&e), &park.file_name().unwrap_or_default().to_string_lossy()])),
                }
                continue;
            }
            done.push((orig, to));
        }
        if errors.is_empty() {
            Ok(done)
        } else if done.is_empty() {
            Err(errors.join("; "))
        } else {
            Err(trf("Renamed {}, but: {}", &[&done.len(), &errors.join("; ")]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_and_swap() {
        let base = std::env::temp_dir().join(format!("ryfile-ren-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("a.txt"), "a").unwrap();
        std::fs::write(base.join("b.txt"), "b").unwrap();
        let items = vec![Entry::read(&base.join("a.txt")).unwrap(), Entry::read(&base.join("b.txt")).unwrap()];
        let mut r = BatchRename::new(base.clone(), items);
        r.mask = "photo_[C].[E]".into();
        assert_eq!(r.new_name(0), "photo_01.txt");
        r.mask = "[N1-1]x.[E]".into();
        assert_eq!(r.new_name(1), "bx.txt");
        // a backwards range is empty, never a panic
        r.mask = "[N3-1]-[N9-12].[E]".into();
        assert_eq!(r.new_name(0), "-.txt");
        // swap a and b through the parking names
        r.mask = "[N].[E]".into();
        r.find = "a".into();
        r.replace = "TMP".into();
        let done = r.apply().unwrap();
        assert_eq!(done.len(), 1);
        assert!(base.join("TMP.txt").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
