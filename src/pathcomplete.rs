//! Completion of a path typed in the path bar (and a file chooser's location, which is the
//! same field): the items of the folder the text is in whose names start with its last
//! part, as a shell completes them. Tab puts in what all of them share, or the one there
//! is; the arrows walk a list of them under the field.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most names offered.
const MAX: usize = 200;

/// What a text can be completed with: the part kept (up to its last slash) and the names
/// that go after it, each with whether it is a folder (folders first).
#[derive(Debug, Default, PartialEq)]
pub struct Candidates {
    pub base: String,
    pub prefix: String,
    pub items: Vec<(String, bool)>,
}

impl Candidates {
    /// The text with a name put in: a folder's with a slash after it, to go on typing in it.
    pub fn apply(&self, i: usize) -> Option<String> {
        let (name, dir) = self.items.get(i)?;
        Some(format!("{}{}{}", self.base, name, if *dir { "/" } else { "" }))
    }

    /// Tab: the one name there is, or what every name shares when that is more than what
    /// was typed; None when there is nothing to add.
    pub fn complete(&self) -> Option<String> {
        if self.items.len() == 1 {
            return self.apply(0);
        }
        let common = common_prefix(self.items.iter().map(|(n, _)| n.as_str()));
        (common.chars().count() > self.prefix.chars().count()).then(|| format!("{}{common}", self.base))
    }
}

/// The longest start every name shares, regardless of case, spelled as the first name has it.
pub fn common_prefix<'a>(mut names: impl Iterator<Item = &'a str>) -> String {
    let Some(first) = names.next() else { return String::new() };
    let mut len = first.chars().count();
    for n in names {
        len = first.chars().zip(n.chars()).take(len).take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase())).count();
    }
    first.chars().take(len).collect()
}

/// A folder read: where, when, its items (names, whether a folder).
type Listing = (PathBuf, Instant, Vec<(String, bool)>);

thread_local! {
    /// The folder read last, its items and when: typing in one folder reads it once.
    static CACHE: RefCell<Option<Listing>> = const { RefCell::new(None) };
}

/// The items of a folder on this computer (names, whether a folder), read again after a
/// couple of seconds.
fn read(dir: &Path) -> Vec<(String, bool)> {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((d, at, items)) = &*c
            && d == dir
            && at.elapsed() < Duration::from_secs(2)
        {
            return items.clone();
        }
        let items: Vec<(String, bool)> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| {
                        let is_dir = e.file_type().is_ok_and(|t| t.is_dir() || t.is_symlink() && e.path().is_dir());
                        (e.file_name().to_string_lossy().into_owned(), is_dir)
                    })
                    .collect()
            })
            .unwrap_or_default();
        *c = Some((dir.to_path_buf(), Instant::now(), items.clone()));
        items
    })
}

/// What `text` can be completed with; `cwd` is the folder a relative path starts from.
/// None for a server's address (only folders on this computer are read).
pub fn candidates(text: &str, cwd: Option<&Path>) -> Option<Candidates> {
    if text.is_empty() || text.starts_with("\\\\") || text.contains("://") && !text.starts_with("file://") {
        return None;
    }
    let (base, prefix) = match text.rfind('/') {
        Some(i) => (&text[..=i], &text[i + 1..]),
        // "~" alone is the home folder: completed to "~/"
        None if text == "~" => return Some(Candidates { base: String::new(), prefix: "~".into(), items: vec![("~".into(), true)] }),
        None => ("", text),
    };
    let dir = if base.is_empty() { cwd?.to_path_buf() } else { crate::fsx::expand_tilde(base) };
    let dir = if dir.is_absolute() { dir } else { cwd?.join(dir) };
    if crate::vfs::is_remote(&dir) {
        return None;
    }
    let lower = prefix.to_lowercase();
    let mut items: Vec<(String, bool)> =
        read(&dir).into_iter().filter(|(n, _)| (prefix.starts_with('.') || !n.starts_with('.')) && n.to_lowercase().starts_with(&lower)).collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| crate::fsx::natural_cmp(&a.0, &b.0)));
    items.truncate(MAX);
    Some(Candidates { base: base.to_string(), prefix: prefix.to_string(), items })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::create_dir(d.join("Documents")).unwrap();
        std::fs::create_dir(d.join("Downloads")).unwrap();
        std::fs::write(d.join("dog.txt"), "x").unwrap();
        std::fs::write(d.join(".hidden"), "x").unwrap();
        let root = format!("{}/", d.display());
        let c = candidates(&format!("{root}do"), None).unwrap();
        assert_eq!(c.items, vec![("Documents".into(), true), ("Downloads".into(), true), ("dog.txt".into(), false)]);
        // "do" is all three share: nothing to add; "Doc" has one
        assert_eq!(c.complete(), None);
        assert_eq!(candidates(&format!("{root}Doc"), None).unwrap().complete(), Some(format!("{root}Documents/")));
        assert_eq!(candidates(&format!("{root}dow"), None).unwrap().complete(), Some(format!("{root}Downloads/")));
        // relative to the folder shown; hidden names only when a dot is typed
        let c = candidates("D", Some(d)).unwrap();
        assert_eq!(c.items.len(), 3);
        assert_eq!(c.apply(2), Some("dog.txt".into()));
        assert_eq!(candidates(&format!("{root}."), None).unwrap().items, vec![(".hidden".into(), false)]);
        assert_eq!(candidates(&root, None).unwrap().items.len(), 3);
        assert!(candidates("\\\\server\\share", None).is_none());
        assert!(candidates("sftp://host/x", None).is_none());
        assert_eq!(candidates("~", None).unwrap().complete(), Some("~/".into()));
        assert_eq!(common_prefix(["Documents", "docs"].into_iter()), "Doc");
    }
}
